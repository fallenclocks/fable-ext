//! Two-stage FableExt runtime boot, the per-frame tick, and the C ABI lifecycle exports
//! (`fablex_bootstrap`, `fablex_tick`, `fablex_shutdown`, `fablex_is_bootstrapped`,
//! `fablex_boot_stage`, `fablex_notify_world_ready`).
//!
//! * **Stage 0** runs from the proxy's IAT hook, before the game's own code: executable
//!   allowlist, logging, build identity, bridge hooks (file/VFS, DirectStorage, DX12 Present,
//!   ExitProcess), mod preflight with per-mod isolation, and the VFS mounts the game needs
//!   from its very first file open. It may run on a worker thread, so it assumes nothing
//!   about thread affinity.
//! * **Stage 1** runs on the game's render thread at the first DX12 Present: co-saves, native
//!   plugins, Lua, hot reload, then `on_init` and `on_world_pre_init`. If no Present arrives
//!   within `boot.stage1_fallback_seconds`, a watchdog runs Stage 1 anyway (`FX-W003`).
//! * Every Present after that drives [`tick_runtime`]. Hosts without a Present hook can call
//!   `fablex_tick` themselves; it runs Stage 1 first if needed.
//! * `ExitProcess` runs [`shutdown_runtime`] so plugins unload and logs flush on a normal exit.
//! * `on_world_ready` fires only when the game reports a loaded world
//!   ([`notify_world_ready`]), never at DLL load.

#![allow(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, TryLockError};
use std::time::{Duration, Instant};

use fablex_abi::{FablexStatus, FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR};
use fablex_bridge_api::{DomainId, EngineBridge, HookContext, HookPoint, OverrideSource, VPath};
use fablex_scene::data_doc::DataDocument;
use fablex_scene::{ErrorCode, LoadOrderFile, ResolvedMod, SceneCheckOptions, TransactionLog};
use fablex_script::{ScriptHost, ScriptHostOptions};
use fablex_sdk::{
    cosave_path_for_save, file_modified_unix_ms, hash_file_sha256, pairing,
    pending_cosave_path_for_save, unix_now_ms, CoSaveError, CoSaveHeader, CoSaveStore, Finalize,
    Pairing, PairingInputs, PairingState, SaveHash, SaveSweepPolicy, DEFAULT_CLOCK_SLACK_MS,
    DEFAULT_MAX_SAVE_DELAY_MS,
};
use forzatech_bridge::{
    detect_safe_mode_from_env_and_args, frame, gating_build_string, probe_current_process,
    BridgeConfig, BuildIdentity, ForzaTechBridge, FX_E310_CODE,
};
use tracing::{error, info, warn};

use crate::boot::{
    current_exe_file_name, exe_allowed, BootConfig, BootSafeMode, TickSource, UnpairedPolicy,
};
use crate::crashwatch_session::CrashWatch;
use crate::hot_reload::HotReloader;
use crate::isolation::{check_with_isolation, dependents_closure};
use crate::native_loader::{NativeHostContext, NativePluginManager};
use crate::safety_gate::{self, OnlineState, SafetyMode, SafetyVerdict};

/// Boot progress reported by [`boot_stage`] / `fablex_boot_stage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum BootStage {
    /// Not booted (or shut down, or this executable is not allowed).
    NotBooted = 0,
    /// Stage 0 done: hooks and VFS are live, scripts and plugins not loaded yet.
    Stage0 = 1,
    /// Stage 1 done: scripts and plugins loaded and ticking.
    Running = 2,
}

static BOOT_STAGE: AtomicU8 = AtomicU8::new(0);
/// Bumped on every Stage 0 and shutdown, so a stale fallback watchdog does nothing.
static BOOT_GENERATION: AtomicU64 = AtomicU64::new(0);
static RUNTIME_CELL: OnceLock<Mutex<Option<StageRuntime>>> = OnceLock::new();

pub(crate) fn runtime_lock() -> &'static Mutex<Option<StageRuntime>> {
    RUNTIME_CELL.get_or_init(|| Mutex::new(None))
}

pub(crate) fn lock_runtime() -> MutexGuard<'static, Option<StageRuntime>> {
    runtime_lock().lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
#[allow(unsafe_code)]
pub(crate) fn with_native_api_for_test(visit: impl FnOnce(fablex_sdk::HostApi<'_>)) {
    let slot = lock_runtime();
    let native = &slot.as_ref().unwrap().live.as_ref().unwrap().native_plugins;
    // SAFETY: the lock keeps the live host table and context alive throughout the visit.
    let api = unsafe { fablex_sdk::HostApi::from_raw(native.host_api_for_tests()) }.unwrap();
    visit(api);
}

/// Only call while holding the runtime lock.
pub(crate) fn set_stage(stage: BootStage) {
    BOOT_STAGE.store(stage as u8, Ordering::Release);
}

/// Current boot stage.
#[must_use]
pub fn boot_stage() -> BootStage {
    match BOOT_STAGE.load(Ordering::Acquire) {
        1 => BootStage::Stage0,
        2 => BootStage::Running,
        _ => BootStage::NotBooted,
    }
}

/// Stage 1 state: everything that runs mod code.
struct LiveRuntime {
    script_host: Arc<ScriptHost>,
    cosave: Arc<Mutex<CoSaveStore>>,
    /// Configured before any mod can write. Never shared with a live world.
    empty_store: CoSaveStore,
    native_plugins: NativePluginManager,
    hot_reloader: Option<HotReloader>,
    /// Monotonic sequence cursor into `script_host.diagnostics_since(...)` (`#268`).
    script_diag_seq: u64,
    /// Monotonic cursor into `script_host.logs_since(...)` (`#268`).
    script_log_cursor: usize,
}

/// A direct capture precedes the write. A folder observer may have seen
/// bytes already, and might never receive a separate completion.
struct RejectedCapture {
    generation: u64,
    state: RejectionState,
}

enum RejectionState {
    /// Only an explicit completion or fresh capture can resolve a direct veto.
    Direct,
    /// The observer may never receive a completion. An unknown digest needs
    /// a readable baseline before any later write can be called distinct.
    Observer(Option<SaveHash>),
    /// Also suppress observer replays of an already rejected completion.
    Settled(SaveHash),
}

impl RejectionState {
    fn distinct_observation(&mut self, path: &Path, ambiguous: bool) -> Option<SaveHash> {
        let previous = match self {
            Self::Direct => return None,
            Self::Observer(hash) => *hash,
            Self::Settled(hash) => Some(*hash),
        };
        let current = hash_file_on_worker(path.to_path_buf());
        if current == previous {
            return None;
        }
        if previous.is_none() {
            // The first readable observation identifies the skipped bytes.
            *self = Self::Settled(current?);
            return None;
        }
        if ambiguous && (current.is_none() || matches!(self, Self::Observer(_))) {
            // An unreadable write during a load invalidates even a settled digest.
            *self = Self::Observer(current);
            return None;
        }
        current
    }
}

/// Tracked `.fablex.pending` snapshot waiting for the game's save file to finish writing.
struct PendingSaveRecord {
    /// None denotes crash recovery. A path alone never identifies a live world.
    generation: Option<u64>,
    /// Retain the identities of both files, so an older transaction cannot
    /// overwrite a replacement sidecar or bind someone else's pending snapshot.
    pending_header: fablex_sdk::CoSaveHeader,
    previous_sidecar: Option<fablex_sdk::CoSaveHeader>,
    save_path: PathBuf,
    pending_path: PathBuf,
    sidecar_path: PathBuf,
    replaces: Option<SaveHash>,
    /// Observed save identity when the originating world ended.
    retired_stat: Option<(u64, std::time::SystemTime)>,
    /// Last observed size and write time for reconciler stability.
    last_stat: Option<(u64, std::time::SystemTime)>,
    /// Mod-range items stripped by `PersistenceBridge` before save, to restore after save.
    stripped_mod_items: Vec<fablex_bridge_api::PersistedModItem>,
}

/// Complete active runtime instance managed by `fablex_core.dll`.
pub struct StageRuntime {
    /// Active mods root directory.
    pub mods_dir: PathBuf,
    /// Active ForzaTech bridge (Win32 hooks, VFS, DX12 overlay, Recon).
    pub bridge: Arc<ForzaTechBridge>,
    /// Game build probed at Stage 0.
    pub identity: BuildIdentity,
    /// Mods disabled for this session (failed checks, failed plugins, their dependents).
    pub disabled_mods: BTreeSet<String>,
    /// Owners discovered before load-order filtering, isolation and Stage 1 remounts.
    installed_save_owners: fablex_scene::solver::DiscoveredOwners,
    /// Transactional rollback handles committed during boot.
    pub transaction_log: Option<TransactionLog>,
    flags: FablexUserFlags,
    boot_cfg: BootConfig,
    resolved_mods: Vec<ResolvedMod>,
    load_order: Vec<String>,
    /// New content records (`content/*.json`) after engine registration.
    content: Arc<fablex_scene::ContentRegistry>,
    /// Content ID ledger (`_runtime/content_ids.json`); `None` when it could not be read.
    content_ledger: Option<fablex_scene::ContentIdLedger>,
    live: Option<LiveRuntime>,
    frames_ticked: u64,
    /// Lease generation last written to the log (crash bundles carry the recent log).
    leases_logged: u64,
    world_ready_count: u64,
    /// What fired the first world-ready (`hook:game.world_loaded`, `dev...`, `notify`).
    world_ready_source: Option<String>,
    /// Which lifecycle IDs are hooked on this build.
    lifecycle: crate::lifecycle::BindReport,
    /// Preflight options from Stage 0, reused to remount without mods disabled in Stage 1.
    check_opts: SceneCheckOptions,
    /// Save file the current co-save belongs to (last save written or loaded).
    current_save: Option<PathBuf>,
    /// An unidentified load detached the shared store. Boot without a prior load is still writable.
    awaiting_save_path: bool,
    /// Per-world item IDs the bridge could not restore. Absence in live state is
    /// not evidence that the player consumed one of these items.
    unrestored_items: BTreeSet<String>,
    /// A failed bridge operation can leave a partially modified live inventory.
    inventory_untrusted: bool,
    /// A bridge appearing mid-world cannot distinguish stale items from this
    /// world's inventory until it participates in an actual load.
    defer_inventory_capture: bool,
    /// Failed reads survive world changes until the slot is read or preserved.
    recovery_backups: BTreeMap<PathBuf, &'static str>,
    /// Pending before-save snapshots waiting to be bound or discarded once the save settles.
    pending_saves: BTreeMap<PathBuf, PendingSaveRecord>,
    save_generation: u64,
    #[cfg(test)]
    pub(crate) test_persistence: Option<Arc<dyn fablex_bridge_api::PersistenceBridge>>,
    /// After-only notifications carry no transaction ID. Identical bytes without
    /// a fresh write observation are indistinguishable from a duplicate. None
    /// only covers an unavailable file, never a later readable save.
    finished_saves: BTreeMap<PathBuf, Option<SaveHash>>,
    /// A failed before-save can precede the write by an arbitrary interval. Key
    /// by game path, since distinct extensions can share a sidecar.
    rejected_captures: BTreeMap<PathBuf, RejectedCapture>,
    /// Mods disabled for the currently loaded save due to `FX-E409` (saved co-save schema newer
    /// than installed mod). Their data stays parked and untouched until the mod is updated or
    /// another save is loaded.
    cosave_disabled_mods: BTreeSet<String>,
    crashwatch: Option<CrashWatch>,
    /// What started Stage 1 (`present`, `tick`, `fallback-timer`, ...), for the self-test.
    stage1_trigger: String,
    /// Safety gate verdict from Stage 0; Stage 1 re-checks against it.
    safety: SafetyVerdict,
    /// Host executable file name (for `last_boot.json`, `#276`).
    exe_name: String,
    /// Diagnostic codes for each disabled mod (for `last_boot.json` and selftest).
    disabled_codes: BTreeMap<String, Vec<String>>,
    /// Plain-English disable reason per disabled mod (for the F10 Mod Status page).
    disabled_reasons: BTreeMap<String, String>,
    /// Effective boot safe mode for this session (`#277`).
    effective_safe_mode: BootSafeMode,
    recovery_boundary: Option<u64>,
    /// The exact game slot and sidecar that supplied this world's mod state.
    recovery_source: Option<(PathBuf, fablex_sdk::CoSaveHeader)>,
    /// `true` when the automatic boot-loop guard skipped native plugins (`#277`).
    boot_loop_guarded: bool,
    /// Consecutive unfinished starts observed before this launch (`#277`).
    boot_loop_unfinished_starts: u32,
    /// Set once the first frame finishes and clears `_runtime/boot_state.json` (`#277`).
    boot_health_cleared: bool,
    /// Stage 1's re-check found a stricter verdict: no mods load this session.
    disarmed: bool,
    /// `ExitProcess` path (`#272`) has already run: hooks and native plugins stay mapped until
    /// Windows terminates the process, while ticks/queries treat the runtime as stopped.
    exited: bool,
    /// Core notices queue (supervisor suspensions/resumes/quarantines, toasts; `F-43`).
    notices: Arc<crate::notices::NoticeQueue>,
}

impl std::fmt::Debug for StageRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StageRuntime")
            .field("mods_dir", &self.mods_dir)
            .field("live", &self.live.is_some())
            .field(
                "native_plugins",
                &self.live.as_ref().map(|l| l.native_plugins.loaded_count()),
            )
            .field("frames_ticked", &self.frames_ticked)
            .finish_non_exhaustive()
    }
}

impl StageRuntime {
    fn active_save_mods(&self) -> impl Iterator<Item = &ResolvedMod> {
        self.resolved_mods.iter().filter(|m| {
            !self.disabled_mods.contains(&m.mod_id)
                && !self.cosave_disabled_mods.contains(&m.mod_id)
        })
    }

    pub(crate) fn protected_save_mods(
        &self,
        active: &BTreeSet<String>,
        store: &CoSaveStore,
    ) -> BTreeSet<String> {
        // Remounts can remove failed plugins and dependents from the resolved plan.
        // Only a complete scan can distinguish uninstalled owners from unreadable ones.
        if self.installed_save_owners.complete {
            self.installed_save_owners
                .ids
                .difference(active)
                .cloned()
                .collect()
        } else {
            let mut owners = store.mods_with_data();
            owners.extend(store.mod_ledger().keys().cloned());
            owners.retain(|id| !active.contains(id));
            owners
        }
    }

    fn inventory_error(&mut self, error: impl std::fmt::Display) -> String {
        self.inventory_untrusted = true;
        let message = format!(
            "Inventory isolation failed: {error}. Co-save writes paused until a successful reload."
        );
        self.log(
            &serde_json::json!({
                "code": "FX-W060", "level": "warn", "component": "fablex-lifecycle",
                "message": message,
            })
            .to_string(),
        );
        message
    }

    fn return_stripped_items(&mut self, items: &[fablex_bridge_api::PersistedModItem]) {
        if items.is_empty() {
            return;
        }
        let Some(persistence) = self.persistence() else {
            self.inventory_error("inventory bridge unavailable");
            return;
        };
        match fablex_bridge_api::finish_isolated_save(persistence, items) {
            Ok(parked) => self
                .unrestored_items
                .extend(parked.into_iter().map(|item| item.id)),
            Err(error) => {
                self.inventory_error(error);
            }
        }
    }

    fn persistence(&self) -> Option<&dyn fablex_bridge_api::PersistenceBridge> {
        #[cfg(test)]
        if let Some(bridge) = &self.test_persistence {
            return Some(bridge.as_ref());
        }
        self.bridge.query_persistence()
    }

    /// A gate re-check refused after Stage 0: no mods load this session.
    pub(crate) fn disarm(&mut self, safety: SafetyVerdict) {
        self.disarmed = true;
        self.safety = safety;
    }

    fn in_recovery(&self) -> bool {
        self.effective_safe_mode == BootSafeMode::NoMods
    }

    // A timestamp can rule out an interrupted save, never establish a pairing.
    fn pre_recovery(&self, header: &fablex_sdk::CoSaveHeader) -> bool {
        self.recovery_boundary.is_some_and(|cutoff| {
            header.written_unix_ms <= cutoff || header.written_unix_ms > unix_now_ms()
        })
    }

    pub(crate) fn is_exited(&self) -> bool {
        self.exited
    }

    pub(crate) fn log(&self, line: &str) {
        emit_log(&self.mods_dir, self.crashwatch.as_ref(), line);
    }
}

/// [`emit_log`] before the runtime (and its crash watcher) exists.
pub(crate) fn emit_log_plain(mods_dir: &Path, line: &str) {
    emit_log(mods_dir, None, line);
}

fn emit_log(mods_dir: &Path, cw: Option<&CrashWatch>, line: &str) {
    append_runtime_log(mods_dir, line);
    if let Some(cw) = cw {
        cw.push_log(line);
    }
}

/// User-level `_config/fablex.toml` flags parsed during bootstrap.
#[derive(Debug, Clone, Default)]
pub struct FablexUserFlags {
    /// `ui.overlay_enabled`. Defaults to `false` until the overlay is verified on real
    /// hardware; safe mode forces it off.
    pub overlay_enabled: bool,
    /// Overlay was turned off on purpose (safe mode or explicit `overlay_enabled = false`):
    /// logs `FX-E310`. Off-by-default alone does not.
    pub overlay_safe_mode: bool,
    /// `fablex.recon` (defaults to `false`).
    pub recon_enabled: bool,
    /// `ui.console_enabled` (default `true`): register the in-game console window when the
    /// overlay is on.
    pub console_enabled: bool,
    /// `ui.console_hotkey` as written (parsed with `KeyChord::parse`; default `Grave`).
    pub console_hotkey: Option<String>,
    /// `ui.explorer_enabled` (default `true`): register the object explorer window when the
    /// overlay is on.
    pub explorer_enabled: bool,
    /// `ui.explorer_hotkey` as written (default `F9`).
    pub explorer_hotkey: Option<String>,
    /// `dev.game_build_override`: pretend to be this game build for `game_build_range`
    /// checks (for testing mods against a future build). Not for players.
    pub game_build_override: Option<String>,
    /// `dev.mark_key`: optional hotkey (no default) driving action-mark trial boundaries (`F-73`).
    pub mark_key: Option<String>,
    /// `ui.fallback_fonts` (default `true`) and `ui.fallback_font_path`.
    pub overlay_fonts: forzatech_bridge::config::OverlayFontConfig,
    /// `core.runtime`: which plumbing this session runs on (`FX-W004` when the setting
    /// could not be followed).
    pub core_runtime: crate::core_runtime::RuntimeSelection,
}

impl FablexUserFlags {
    /// Reads `<mods_dir>/_config/fablex.toml` merged with process env and CLI flags.
    #[must_use]
    pub fn load(mods_dir: &Path) -> Self {
        let safe_mode = detect_safe_mode_from_env_and_args();
        let mut overlay_enabled = false;
        let mut overlay_explicitly_off = false;
        let mut recon_enabled = std::env::var("FABLEX_RECON")
            .map(|v| v.trim() == "1" || v.trim().eq_ignore_ascii_case("true"))
            .unwrap_or(false);

        let mut game_build_override = None;
        let mut mark_key = None;
        let mut console_enabled = true;
        let mut console_hotkey = None;
        let mut overlay_fonts = forzatech_bridge::config::OverlayFontConfig::default();
        let mut explorer_enabled = true;
        let mut explorer_hotkey = None;
        let cfg_path = mods_dir.join("_config").join("fablex.toml");
        let parsed = fs::read_to_string(&cfg_path)
            .ok()
            .and_then(|raw| toml::from_str::<toml::Value>(&raw).ok());
        let core_runtime = crate::core_runtime::RuntimeSelection::from_config(parsed.as_ref());
        if let Some(val) = parsed {
            if let Some(flag) = val
                .get("ui")
                .and_then(|t| t.get("overlay_enabled"))
                .and_then(toml::Value::as_bool)
            {
                overlay_enabled = flag;
                overlay_explicitly_off = !flag;
            }
            if let Some(flag) = val
                .get("fablex")
                .and_then(|t| t.get("recon"))
                .and_then(toml::Value::as_bool)
            {
                recon_enabled = recon_enabled || flag;
            }
            let ui = val.get("ui");
            if let Some(flag) = ui
                .and_then(|t| t.get("console_enabled"))
                .and_then(toml::Value::as_bool)
            {
                console_enabled = flag;
            }
            console_hotkey = ui
                .and_then(|t| t.get("console_hotkey"))
                .and_then(toml::Value::as_str)
                .map(str::to_owned);
            if let Some(flag) = ui
                .and_then(|t| t.get("fallback_fonts"))
                .and_then(toml::Value::as_bool)
            {
                overlay_fonts.fallback_fonts = flag;
            }
            overlay_fonts.extra_font = ui
                .and_then(|t| t.get("fallback_font_path"))
                .and_then(toml::Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(std::path::PathBuf::from);
            if let Some(flag) = ui
                .and_then(|t| t.get("explorer_enabled"))
                .and_then(toml::Value::as_bool)
            {
                explorer_enabled = flag;
            }
            explorer_hotkey = ui
                .and_then(|t| t.get("explorer_hotkey"))
                .and_then(toml::Value::as_str)
                .map(str::to_owned);
            game_build_override = val
                .get("dev")
                .and_then(|t| t.get("game_build_override"))
                .and_then(toml::Value::as_str)
                .map(str::to_owned);
            mark_key = val
                .get("dev")
                .and_then(|t| t.get("mark_key"))
                .and_then(toml::Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned);
        }

        Self {
            overlay_enabled: overlay_enabled && !safe_mode,
            overlay_safe_mode: safe_mode || overlay_explicitly_off,
            recon_enabled,
            console_enabled,
            console_hotkey,
            explorer_enabled,
            explorer_hotkey,
            game_build_override,
            mark_key,
            overlay_fonts,
            core_runtime,
        }
    }
}

/// Registers the object explorer window and logs its toggle key (`FX-I051`) or why it is
/// unavailable (`FX-W051`).
fn register_explorer_window(
    mods_dir: &Path,
    cw: Option<&CrashWatch>,
    bridge: &ForzaTechBridge,
    flags: &FablexUserFlags,
) {
    let (hotkey, warning) = crate::explorer_window::parse_hotkey(flags.explorer_hotkey.as_deref());
    if let Some(why) = warning {
        emit_log(
            mods_dir,
            cw,
            &serde_json::json!({
                "code": "FX-W051",
                "level": "warn",
                "component": "fablex-explorer",
                "message": format!("ui.explorer_hotkey is not a valid key: {why}"),
            })
            .to_string(),
        );
    }
    let line = match crate::explorer_window::register(bridge.overlay_ui(), hotkey) {
        Ok(_) => serde_json::json!({
            "code": "FX-I051",
            "level": "info",
            "component": "fablex-explorer",
            "message": format!("Object explorer ready: press {hotkey} to open it"),
            "hotkey": hotkey.to_string(),
        }),
        Err(err) => serde_json::json!({
            "code": "FX-W051",
            "level": "warn",
            "component": "fablex-explorer",
            "message": format!("Object explorer unavailable: {err}"),
        }),
    };
    emit_log(mods_dir, cw, &line.to_string());
}

/// Registers the in-game console window and logs its toggle key (`FX-I050`) or why it is
/// unavailable (`FX-W050`).
fn register_console_window(
    mods_dir: &Path,
    cw: Option<&CrashWatch>,
    bridge: &ForzaTechBridge,
    flags: &FablexUserFlags,
) {
    let (hotkey, hotkey_warning) =
        crate::console_window::parse_hotkey(flags.console_hotkey.as_deref());
    if let Some(why) = hotkey_warning {
        emit_log(
            mods_dir,
            cw,
            &serde_json::json!({
                "code": "FX-W050",
                "level": "warn",
                "component": "fablex-console",
                "message": format!("ui.console_hotkey is not a valid key: {why}"),
            })
            .to_string(),
        );
    }
    let line = match crate::console_window::register(bridge.overlay_ui(), hotkey) {
        Ok(_) => serde_json::json!({
            "code": "FX-I050",
            "level": "info",
            "component": "fablex-console",
            "message": format!("In-game console ready: press {hotkey} to open it"),
            "hotkey": hotkey.to_string(),
        }),
        Err(err) => serde_json::json!({
            "code": "FX-W050",
            "level": "warn",
            "component": "fablex-console",
            "message": format!("In-game console unavailable: {err}"),
        }),
    };
    emit_log(mods_dir, cw, &line.to_string());
}

/// Resolves `mods_dir` using `FABLEX_MODS_DIR`, `--mods-dir` CLI arg, or `<exe_dir>\FableExtMods`.
#[must_use]
pub fn resolve_mods_dir(explicit: Option<&Path>) -> PathBuf {
    if let Some(p) = explicit {
        return p.to_path_buf();
    }
    if let Some(env_val) = std::env::var_os("FABLEX_MODS_DIR") {
        if !env_val.is_empty() {
            return PathBuf::from(env_val);
        }
    }
    let mut next_is_mods = false;
    for arg in std::env::args_os() {
        if next_is_mods {
            return PathBuf::from(arg);
        }
        let lossy = arg.to_string_lossy();
        if lossy == "--mods-dir" {
            next_is_mods = true;
        } else if let Some(rest) = lossy.strip_prefix("--mods-dir=") {
            return PathBuf::from(rest);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join("FableExtMods");
        }
    }
    PathBuf::from("FableExtMods")
}

/// Runs Stage 0 and Stage 1 back to back (tools, tests and hosts without a Present hook).
///
/// Mods that fail preflight or whose plugin fails to load are disabled with their dependents
/// (`FX-E407` per mod); the rest still boot.
pub fn bootstrap_runtime_with_dir(explicit_mods_dir: Option<&Path>) -> Result<(), String> {
    boot_stage0(explicit_mods_dir)?;
    boot_stage1()
}

/// Stage 0: allowlist, logging, build identity, hooks, preflight and VFS mounts.
///
/// Idempotent: returns `Ok` if a runtime already exists.
///
/// With `[core] runtime = "sledgehammer"` the stages run through Sledgehammer's staged boot
/// instead ([`crate::sledgehammer_boot`]); everything after the gate is the same code.
pub fn boot_stage0(explicit_mods_dir: Option<&Path>) -> Result<(), String> {
    init_tracing();
    let mods_dir = resolve_mods_dir(explicit_mods_dir);
    if crate::sledgehammer_boot::selected(&mods_dir) {
        return crate::sledgehammer_boot::stage0(mods_dir);
    }

    let mut slot = lock_runtime();
    if slot.as_ref().is_some_and(|rt| rt.exited) {
        let _ = slot.take();
    }
    if slot.is_some() {
        return Ok(());
    }

    let boot_cfg = BootConfig::load(&mods_dir);
    let exe_name = current_exe_file_name();
    if let Err(reason) = exe_allowed(&exe_name, &boot_cfg) {
        // Not the game: stay completely passive (no hooks, no files beyond this note).
        info!("FableExt not booting: {reason}");
        return Err(format!("FX-W001: not booting in this executable: {reason}"));
    }
    // Safety gate (Store/GDK build, anti-cheat, online, kill switch) before anything is
    // hooked or written. Checked again in Stage 1.
    let safety = safety_gate::evaluate_current_process(&mods_dir, OnlineState::Unknown);
    if !safety.is_armed() {
        let _ = fs::create_dir_all(mods_dir.join("_runtime").join("logs"));
        for line in safety_log_lines(&safety, "stage0") {
            emit_log(&mods_dir, None, &line);
        }
        warn!("{}", safety.user_message());
        if safety.mode == SafetyMode::PassiveRecon {
            run_passive_recon(&mods_dir);
        }
        let codes: Vec<&str> = safety.reasons.iter().map(|r| r.code.as_str()).collect();
        return Err(format!(
            "{}: FableExt did not arm ({:?})",
            codes.join(","),
            safety.mode
        ));
    }

    stage0_armed(
        &mut slot,
        ArmedStage0 {
            mods_dir,
            boot_cfg,
            exe_name,
            safety,
            identity: None,
        },
    )?;
    let fallback_secs = slot
        .as_ref()
        .map_or(0, |rt| rt.boot_cfg.stage1_fallback_seconds);
    // Stage and generation change only under the runtime lock, so a Present or fallback
    // timer that takes the lock next always sees Stage 0 and never races it backwards.
    let generation = BOOT_GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
    drop(slot);
    frame::set_frame_callback(Some(Arc::new(on_present_frame)));
    frame::set_exit_callback(Some(Arc::new(on_process_exit)));
    if fallback_secs > 0 {
        spawn_stage1_fallback(generation, Duration::from_secs(fallback_secs));
    }
    info!("FableExt Stage 0 complete; waiting for the first Present");
    Ok(())
}

pub(crate) fn init_tracing() {
    use tracing_subscriber::layer::SubscriberExt as _;
    use tracing_subscriber::util::SubscriberInitExt as _;

    let fmt_layer = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_ansi(false);
    let _ = tracing_subscriber::registry()
        .with(fmt_layer)
        .with(crate::runtime_log::RuntimeTracingLayer)
        .try_init();
}

/// What Stage 0 decided before anything is hooked or written: the executable is allowed
/// and the safety gate armed (possibly with warnings).
pub(crate) struct ArmedStage0 {
    pub(crate) mods_dir: PathBuf,
    pub(crate) boot_cfg: BootConfig,
    pub(crate) exe_name: String,
    /// The gate verdict, armed. Its warnings are logged once logging is up.
    pub(crate) safety: SafetyVerdict,
    /// The build identity when the caller already probed it; `None` probes it here.
    pub(crate) identity: Option<BuildIdentity>,
}

/// Stage 0 after the executable filter and the safety gate: logging, build identity,
/// bridge hooks, preflight and VFS mounts. Stores the runtime in `slot` and moves to
/// [`BootStage::Stage0`]. Frame callbacks and the Stage 1 fallback are the caller's.
pub(crate) fn stage0_armed(
    slot: &mut Option<StageRuntime>,
    armed: ArmedStage0,
) -> Result<(), String> {
    let ArmedStage0 {
        mods_dir,
        boot_cfg,
        exe_name,
        safety,
        identity,
    } = armed;
    let _ = fs::create_dir_all(mods_dir.join("_runtime").join("logs"));
    let _ = fs::create_dir_all(mods_dir.join("_runtime").join("cache"));
    let _ = fs::create_dir_all(mods_dir.join("_runtime").join("crash_reports"));
    // Create `_config/fablex.toml` once from built-in defaults if missing so updates that
    // stop shipping `fablex.toml` still give players an editable settings file (#288).
    let _ = fablex_scene::ensure_default_fablex_toml(&mods_dir);
    // Rotate previous session's `fablex.jsonl` to `fablex.prev.jsonl` and start the
    // non-blocking background buffered log writer (#268).
    crate::runtime_log::start_session(&mods_dir);
    // Clear ephemeral cache files and age out content-addressed objects unused >10 boots (F-70).
    let pruned = crate::cache_prune::prune_runtime_cache_by_age(
        &mods_dir.join("_runtime").join("cache"),
        crate::content_cache::MAX_UNUSED_BOOTS,
    );
    if pruned.files > 0 {
        info!(
            "cleared {} stale file(s) ({} KiB) from _runtime/cache",
            pruned.files,
            pruned.bytes / 1024
        );
    }

    let flags = FablexUserFlags::load(&mods_dir);
    // Hooks, native plugin guards and crashwatch read the runtime from here on.
    crate::core_runtime::set_active(flags.core_runtime.active);
    let identity = identity
        .unwrap_or_else(|| probe_current_process(Some(&mods_dir.join("_runtime").join("cache"))));
    let bridge_cfg = BridgeConfig {
        build_info: identity.info.clone(),
        overlay_enabled: flags.overlay_enabled,
        overlay_safe_mode: flags.overlay_safe_mode,
        recon_enabled: flags.recon_enabled,
        vfs_hooks_enabled: true,
        dx12_hooks_enabled: true,
        mods_dir: Some(mods_dir.clone()),
        overlay_fonts: flags.overlay_fonts.clone(),
        sledgehammer_io: flags
            .core_runtime
            .active
            .runs_on_sledgehammer(crate::core_runtime::SledgehammerPart::Io),
    };
    let bridge = Arc::new(ForzaTechBridge::new(bridge_cfg));

    let crashwatch = CrashWatch::start(
        flags.core_runtime.active,
        &mods_dir.join("_runtime").join("crash_reports"),
    );
    let cw = crashwatch.as_ref();

    emit_log(
        &mods_dir,
        cw,
        &serde_json::json!({
            "code": "FX-I001",
            "level": "info",
            "component": "fablex-stage",
            "message": "Stage 0 boot",
            "fablex_version": env!("CARGO_PKG_VERSION"),
            "fablex_commit": crate::boot_state::build_commit_hash(),
            "mods_dir": mods_dir.to_string_lossy(),
            "exe": exe_name,
            "boot_thread": std::thread::current().name().unwrap_or("unnamed"),
            "runtime": flags.core_runtime.active.as_str(),
            "sledgehammer_parts": flags.core_runtime.sledgehammer_parts(),
            "fablex_parts": flags.core_runtime.fablex_parts(),
        })
        .to_string(),
    );
    if let Some(message) = flags.core_runtime.fallback_message() {
        emit_log(
            &mods_dir,
            cw,
            &serde_json::json!({
                "code": "FX-W004",
                "level": "warn",
                "component": "fablex-stage",
                "message": message,
                "runtime": flags.core_runtime.active.as_str(),
            })
            .to_string(),
        );
    }
    emit_log(&mods_dir, cw, &build_identity_log_line(&identity));
    // FX-E310 only when the overlay was turned off on purpose (safe mode or explicit
    // `overlay_enabled = false`); off-by-default alone does not log it.
    if flags.overlay_safe_mode {
        emit_log(
            &mods_dir,
            cw,
            &serde_json::json!({
                "code": FX_E310_CODE,
                "level": "warn",
                "component": "fablex-stage",
                "message": "Safe mode active: DX12 ImGui overlay disabled"
            })
            .to_string(),
        );
    }

    if flags.overlay_enabled && flags.console_enabled {
        register_console_window(&mods_dir, cw, &bridge, &flags);
    }
    if flags.overlay_enabled && flags.explorer_enabled {
        register_explorer_window(&mods_dir, cw, &bridge, &flags);
    }

    // Boot safe mode (`[boot] safe_mode` or one-shot `_config/safe_mode_once`) and the
    // automatic boot-loop guard (`_runtime/boot_state.json`, `#277`).
    let once_safe_mode = crate::boot::consume_safe_mode_once(&mods_dir);
    let manual_safe_mode = once_safe_mode.unwrap_or(boot_cfg.safe_mode);
    let loop_decision = crate::boot_state::begin_boot_attempt(&mods_dir, manual_safe_mode);
    let effective_safe_mode = loop_decision.effective_safe_mode;
    let recovery_boundary = crate::boot_state::recovery_boundary(&mods_dir, effective_safe_mode)
        .unwrap_or_else(|err| {
            emit_log(
                &mods_dir,
                cw,
                &serde_json::json!({
                    "code": "FX-W060",
                    "level": "warn",
                    "component": "fablex-cosave",
                    "message": format!("Cannot verify _runtime/recovery_boundary.json: {err}. Use a separate slot. Before restarting, back up saves and move pending co-saves out of the save folder. Close other instances and check _runtime permissions. Follow recovery troubleshooting before moving recovery_boundary.unsafe aside."),
                })
                .to_string(),
            );
            Some(u64::MAX)
        });
    if loop_decision.boot_loop_guarded {
        emit_log(
            &mods_dir,
            cw,
            &serde_json::json!({
                "code": "FX-W080",
                "level": "warn",
                "component": "fablex-stage",
                "unfinished_starts": loop_decision.prior_unfinished_starts,
                "safe_mode": effective_safe_mode.as_str(),
                "message": format!(
                    "Boot-loop guard active: skipping native plugins because the last {} starts did not finish",
                    loop_decision.prior_unfinished_starts
                ),
            })
            .to_string(),
        );
    } else if effective_safe_mode != BootSafeMode::Off {
        emit_log(
            &mods_dir,
            cw,
            &serde_json::json!({
                "code": "FX-W081",
                "level": "warn",
                "component": "fablex-stage",
                "safe_mode": effective_safe_mode.as_str(),
                "one_shot": once_safe_mode.is_some(),
                "message": match effective_safe_mode {
                    BootSafeMode::NoMods => {
                        "Boot safe mode active (no_mods): FableExt started with zero mods loaded. Co-save I/O is off. Use a separate game save slot to avoid stale mod data."
                    }
                    BootSafeMode::NoNative => {
                        "Boot safe mode active (no_native): FableExt started without native plugins"
                    }
                    BootSafeMode::Off => "",
                },
            })
            .to_string(),
        );
    }

    // Discovery, manifest/schema checks, load-order solver, VFS + patch dry-run.
    // A failing mod is disabled together with its dependents; the rest still boot.
    // When `[boot] safe_mode = "no_mods"` is active, skip mod loading completely.
    let mut tx = TransactionLog::new();
    let user_disabled_mods = crate::boot::load_user_disabled_mods(&mods_dir);
    let check_opts = SceneCheckOptions {
        available_domains: Some(domain_availability_map(&*bridge)),
        available_capabilities: Some(live_capabilities(&*bridge)),
        game_build: flags
            .game_build_override
            .clone()
            .or_else(|| gating_build_string(&identity.info)),
        pipeline_winners: boot_cfg.pipeline_winners.clone(),
        excluded_mods: user_disabled_mods.clone(),
        ..SceneCheckOptions::default()
    };
    let check_opts_for_stage1 = check_opts.clone();
    let mut installed_save_owners = fablex_scene::solver::DiscoveredOwners::default();
    let (
        resolved_mods,
        load_order,
        disabled_mods,
        disabled_codes,
        disabled_reasons,
        patched_documents,
        vfs,
        content_reg,
        content_diags,
        addressing,
    ) = if effective_safe_mode == BootSafeMode::NoMods {
        let (addressing, addr_log) = crate::addressing::boot_for_runtime(&mods_dir, &*bridge);
        for msg in &addr_log {
            emit_log(
                &mods_dir,
                cw,
                &serde_json::json!({
                    "code": "FX-I030",
                    "level": "info",
                    "component": "fablex-addrlib",
                    "message": msg,
                })
                .to_string(),
            );
        }
        (
            Vec::new(),
            Vec::new(),
            BTreeSet::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            Default::default(),
            Default::default(),
            Vec::new(),
            addressing,
        )
    } else {
        let isolated = crate::isolation::check_with_discovery(&mods_dir, &check_opts, |scan| {
            installed_save_owners = scan;
        });
        if !installed_save_owners.complete {
            emit_log(&mods_dir, cw, &serde_json::json!({
                "code": "FX-W060", "level": "warn", "component": "fablex-cosave",
                "message": "Mod discovery was incomplete. Co-save cleanup for inactive owners is paused. Fix unreadable entries or broken links, place each manifest.json directly inside its own mod folder under FableExtMods, then restart."
            }).to_string());
        }
        let outcome = isolated.outcome;
        let mut disabled_mods: BTreeSet<String> =
            isolated.disabled.iter().map(|d| d.mod_id.clone()).collect();
        // Codes and plain-English reasons per disabled mod, for `last_boot.json`, self-test, and F10 Mod Status.
        let mut disabled_codes: BTreeMap<String, Vec<String>> = isolated
            .disabled
            .iter()
            .map(|d| (d.mod_id.clone(), d.codes.clone()))
            .collect();
        let mut disabled_reasons: BTreeMap<String, String> = isolated
            .disabled
            .iter()
            .map(|d| (d.mod_id.clone(), d.reason.clone()))
            .collect();
        for id in &user_disabled_mods {
            if installed_save_owners.ids.contains(id) && disabled_mods.insert(id.clone()) {
                disabled_reasons
                    .insert(id.clone(), "Disabled by player in Mod Settings".to_owned());
            }
        }
        for diag in &outcome.report.diagnostics {
            // Report unresolved asset failures only for the final plan after ID gating.
            if unattributed_asset_error(diag) {
                continue;
            }
            emit_log(
                &mods_dir,
                cw,
                &serde_json::json!({
                    "code": diag.code.as_str(),
                    "level": diag.severity.to_string(),
                    "component": "fablex-scene",
                    "message": diag.what,
                    "mods": diag.mods,
                })
                .to_string(),
            );
        }
        for disabled in &isolated.disabled {
            emit_log(
                &mods_dir,
                cw,
                &mod_disabled_log_line(&disabled.mod_id, &disabled.codes, &disabled.reason),
            );
        }

        // Address library: resolve every ID for this build, then disable the mods whose
        // `requires_ids` did not resolve (FX-E304), with their dependents. This runs before any
        // file is mounted, so a disabled mod contributes no VFS override or data patch either:
        // the preflight is re-run with those mods excluded.
        let (addressing, addr_log) = crate::addressing::boot_for_runtime(&mods_dir, &*bridge);
        for msg in &addr_log {
            emit_log(
                &mods_dir,
                cw,
                &serde_json::json!({
                    "code": "FX-I030",
                    "level": "info",
                    "component": "fablex-addrlib",
                    "message": msg,
                })
                .to_string(),
            );
        }
        let required = addressing.filter_required_ids(outcome.resolved_mods.clone());
        for diag in &required.diagnostics {
            emit_log(
                &mods_dir,
                cw,
                &serde_json::json!({
                    "code": diag.code.as_str(),
                    "level": diag.severity.to_string(),
                    "component": "fablex-addrlib",
                    "message": diag.what,
                    "why": diag.why,
                })
                .to_string(),
            );
        }
        let (outcome, disabled_mods) = if required.disabled.is_empty() {
            (outcome, disabled_mods)
        } else {
            let mut disabled_mods = disabled_mods;
            for id in &required.disabled {
                if disabled_mods.insert(id.clone()) {
                    let reason = "required address-library IDs did not resolve for this game build";
                    disabled_codes.insert(id.clone(), vec!["FX-E304".to_owned()]);
                    disabled_reasons.insert(id.clone(), reason.to_owned());
                    emit_log(
                        &mods_dir,
                        cw,
                        &mod_disabled_log_line(id, &["FX-E304".to_owned()], reason),
                    );
                }
            }
            let mut rerun_opts = check_opts.clone();
            rerun_opts
                .excluded_mods
                .extend(disabled_mods.iter().cloned());
            let rerun = check_with_isolation(&mods_dir, &rerun_opts);
            for disabled in &rerun.disabled {
                if disabled_mods.insert(disabled.mod_id.clone()) {
                    disabled_codes.insert(disabled.mod_id.clone(), disabled.codes.clone());
                    disabled_reasons.insert(disabled.mod_id.clone(), disabled.reason.clone());
                    emit_log(
                        &mods_dir,
                        cw,
                        &mod_disabled_log_line(&disabled.mod_id, &disabled.codes, &disabled.reason),
                    );
                }
            }
            (rerun.outcome, disabled_mods)
        };

        log_asset_failures(&outcome.report.diagnostics, "startup", |line| {
            emit_log(&mods_dir, cw, line);
        });

        // FX-W070: one plain line for players when the game build is newer than the ID table.
        if let Some(res) = addressing.resolution() {
            let steam_build = Some(bridge.build_info().steam_build_id).filter(|b| *b != 0);
            if let Some(msg) =
                crate::addressing::game_update_notice(res, steam_build, required.disabled.len())
            {
                emit_log(
                    &mods_dir,
                    cw,
                    &serde_json::json!({
                        "code": "FX-W070",
                        "level": "warn",
                        "component": "fablex-addrlib",
                        "message": msg,
                        "exe_sha256": res.exe_sha256,
                        "table_version": res.table_version,
                    })
                    .to_string(),
                );
            }
        }

        (
            outcome.resolved_mods,
            outcome.report.load_order,
            disabled_mods,
            disabled_codes,
            disabled_reasons,
            outcome.patched_documents,
            outcome.vfs,
            outcome.content,
            outcome.report.diagnostics,
            addressing,
        )
    };

    // Publish load order to the breadcrumb table before mounting VFS overrides so every file
    // redirect resolves its owning mod index off the hot path (F-51).
    fablex_bridge_api::breadcrumbs::set_load_order(&load_order);

    // Patched cache files and VFS overrides must be live before the game opens any file.
    let build_key = identity
        .info
        .exe_sha256
        .as_deref()
        .unwrap_or(identity.info.exe_version.as_str());
    if let Err(err) = materialize_cache_and_vfs(
        &mods_dir,
        &patched_documents,
        &vfs,
        &load_order,
        build_key,
        &bridge,
        &mut tx,
        None,
        boot_cfg.vfs_strict_format_check,
    ) {
        let report = tx.rollback(err.clone(), load_order.clone());
        bridge.shutdown();
        return Err(format!(
            "FX-E407: cache/VFS mount failed ({err}); rolled back {} steps",
            report.reverted_steps.len()
        ));
    }
    // Content problems drop only the record at fault (see isolation), so log them here.
    for diag in content_diags.iter().filter(|d| {
        matches!(
            d.code,
            ErrorCode::FxE240
                | ErrorCode::FxE241
                | ErrorCode::FxE242
                | ErrorCode::FxW243
                | ErrorCode::FxW244
        )
    }) {
        emit_log(
            &mods_dir,
            cw,
            &serde_json::json!({
                "code": diag.code.as_str(),
                "level": diag.severity.to_string(),
                "component": "fablex-content",
                "mods": diag.mods,
                "message": diag.what,
                "why": diag.why,
                "how_to_fix": diag.how_to_fix,
            })
            .to_string(),
        );
    }
    let (content, content_ledger) =
        register_mod_content(&mods_dir, cw, content_reg, bridge.as_ref());
    crate::addressing::set_active(Some(Arc::clone(&addressing)));
    // Lifecycle hooks (game.world_loaded / save_game / load_game) once their IDs exist.
    let lifecycle = crate::lifecycle::bind(&addressing);
    for line in lifecycle.log_lines() {
        emit_log(&mods_dir, cw, &line);
    }
    set_active_tick_source(TickSource::Present);
    if boot_cfg.tick_source == TickSource::GameUpdate {
        match crate::lifecycle::bind_game_update(
            &addressing,
            Arc::new(|dt| {
                let _ = on_tick_from_source(TickSource::GameUpdate, dt);
            }),
        ) {
            Ok(true) => {
                set_active_tick_source(TickSource::GameUpdate);
                emit_log(
                    &mods_dir,
                    cw,
                    &serde_json::json!({
                        "code": "FX-I060",
                        "level": "info",
                        "component": "fablex-lifecycle",
                        "message": "Tick source switched to game.update",
                        "id": crate::lifecycle::ID_GAME_UPDATE,
                    })
                    .to_string(),
                );
            }
            Ok(false) => {
                emit_log(
                    &mods_dir,
                    cw,
                    &serde_json::json!({
                        "level": "info",
                        "component": "fablex-lifecycle",
                        "message": "tick_source = \"game_update\" requested, but game.update is not defined in the ID table yet; keeping present",
                        "id": crate::lifecycle::ID_GAME_UPDATE,
                    })
                    .to_string(),
                );
            }
            Err(why) => {
                emit_log(
                    &mods_dir,
                    cw,
                    &serde_json::json!({
                        "code": "FX-W060",
                        "level": "warn",
                        "component": "fablex-lifecycle",
                        "message": format!("Lifecycle hook not bound: {why}; keeping present tick source"),
                        "id": crate::lifecycle::ID_GAME_UPDATE,
                    })
                    .to_string(),
                );
            }
        }
    }

    let selftest_disabled = disabled_codes.clone();
    let rt = StageRuntime {
        mods_dir,
        check_opts: check_opts_for_stage1,
        bridge,
        identity,
        disabled_mods,
        installed_save_owners,
        transaction_log: Some(tx),
        flags,
        boot_cfg,
        resolved_mods,
        load_order,
        content: Arc::new(content),
        content_ledger,
        live: None,
        frames_ticked: 0,
        leases_logged: 0,
        world_ready_count: 0,
        world_ready_source: None,
        lifecycle,
        current_save: None,
        awaiting_save_path: false,
        unrestored_items: BTreeSet::new(),
        inventory_untrusted: false,
        defer_inventory_capture: false,
        recovery_backups: BTreeMap::new(),
        pending_saves: BTreeMap::new(),
        save_generation: 0,
        #[cfg(test)]
        test_persistence: None,
        finished_saves: BTreeMap::new(),
        rejected_captures: BTreeMap::new(),
        cosave_disabled_mods: BTreeSet::new(),
        crashwatch,
        stage1_trigger: String::new(),
        safety,
        exe_name,
        disabled_codes,
        disabled_reasons,
        effective_safe_mode,
        recovery_boundary,
        recovery_source: None,
        boot_loop_guarded: loop_decision.boot_loop_guarded,
        boot_loop_unfinished_starts: loop_decision.prior_unfinished_starts,
        boot_health_cleared: false,
        disarmed: false,
        exited: false,
        notices: Arc::new(crate::notices::NoticeQueue::new()),
    };
    for line in safety_log_lines(&rt.safety, "stage0") {
        rt.log(&line); // Warnings only (for example FX-W503); blocking verdicts returned above.
    }
    update_crashwatch_snapshots(&rt);
    if let Some(msg) =
        crate::selftest::start(&rt.mods_dir, &selftest_boot_facts(&rt, &selftest_disabled))
    {
        rt.log(
            &serde_json::json!({
                "code": "FX-I040",
                "level": "info",
                "component": "fablex-selftest",
                "message": msg,
            })
            .to_string(),
        );
    }
    *slot = Some(rt);
    set_stage(BootStage::Stage0);
    crate::runtime_log::flush_active();
    Ok(())
}

/// Stage 1: co-saves, native plugins, Lua, hot reload, `on_init` and `on_world_pre_init`.
///
/// Idempotent. Errors only if Stage 0 has not run.
/// One JSONL line per safety-gate reason.
pub(crate) fn safety_log_lines(verdict: &SafetyVerdict, stage: &str) -> Vec<String> {
    verdict
        .reasons
        .iter()
        .map(|r| {
            serde_json::json!({
                "code": r.code,
                "level": if r.forces == SafetyMode::Armed { "warn" } else { "error" },
                "component": "fablex-stage",
                "stage": stage,
                "mode": format!("{:?}", verdict.mode),
                "message": r.what,
                "detected": r.why,
                "fix": r.fix,
            })
            .to_string()
        })
        .collect()
}

/// Passive recon for a refused launch (`FX-E502` with `fablex.recon = true`): a bridge
/// with every hook off only scans the loaded modules and writes the recon log.
pub(crate) fn run_passive_recon(mods_dir: &Path) {
    let _ = fs::create_dir_all(mods_dir.join("_runtime").join("logs"));
    let identity = probe_current_process(None);
    let bridge = ForzaTechBridge::new(BridgeConfig {
        build_info: identity.info,
        overlay_enabled: false,
        overlay_safe_mode: false,
        recon_enabled: true,
        vfs_hooks_enabled: false,
        dx12_hooks_enabled: false,
        mods_dir: Some(mods_dir.to_path_buf()),
        ..BridgeConfig::default()
    });
    drop(bridge);
}

pub fn boot_stage1() -> Result<(), String> {
    if let Some(result) = crate::sledgehammer_boot::stage1() {
        return result;
    }
    let mut slot = lock_runtime();
    let Some(rt) = slot.as_mut() else {
        return Err("Stage 1 requested before Stage 0".to_owned());
    };
    boot_stage1_locked(rt, "explicit");
    Ok(())
}

pub(crate) fn boot_stage1_locked(rt: &mut StageRuntime, trigger: &str) {
    if rt.live.is_some() || rt.disarmed {
        return;
    }
    // Anti-cheat modules and online sessions can appear after Stage 0: check again before
    // any native plugin or Lua VM goes live. On the Sledgehammer path its staged boot has
    // just re-checked (and called `disarm` if it had to).
    let recheck = if rt
        .flags
        .core_runtime
        .active
        .runs_on_sledgehammer(crate::core_runtime::SledgehammerPart::Boot)
    {
        rt.safety.clone()
    } else {
        safety_gate::evaluate_current_process(&rt.mods_dir, OnlineState::Unknown)
    };
    if recheck.requires_disarm_from(&rt.safety) {
        for line in safety_log_lines(&recheck, "stage1") {
            rt.log(&line);
        }
        warn!("{}", recheck.user_message());
        rt.disarmed = true;
        rt.safety = recheck;
        return;
    }
    trigger.clone_into(&mut rt.stage1_trigger);
    rt.log(
        &serde_json::json!({
            "code": "FX-I003",
            "level": "info",
            "component": "fablex-stage",
            "message": "Stage 1 boot",
            "trigger": trigger,
            "frames_presented": frame::frames_presented(),
        })
        .to_string(),
    );
    let mods_dir = rt.mods_dir.clone();
    let mut tx = rt.transaction_log.take().unwrap_or_default();

    // Shared script host state (event bus, co-saves) used by both tiers.
    // The co-save store stays in memory and is written next to the game save when the game
    // saves (`notify_game_saved`), and replaced when it loads one (`notify_game_loaded`).
    let cfg_override_dir = mods_dir.join("_config");
    let mut empty_store = CoSaveStore::new();
    rt.boot_cfg.apply_cosave_limits(&mut empty_store);
    empty_store.set_journal_enabled(true);
    let cosave = Arc::new(Mutex::new(empty_store.clone()));
    let script_host = Arc::new(ScriptHost::new(ScriptHostOptions {
        engine_bridge: rt.bridge.clone(),
        multiplexer: Arc::new(fablex_scene::CallbackMultiplexer::new()),
        cosave: Arc::clone(&cosave),
        // Always set: `fablex.config.set` and the settings menu create `_config/` on first save.
        config_override_dir: Some(cfg_override_dir.clone()),
    }));
    script_host.set_addressing(
        crate::addressing::active().map(|a| a as Arc<dyn fablex_addrlib::Addressing>),
    );
    // `fablex.ui` windows for Lua mods; without the overlay they stay inert objects.
    if rt.flags.overlay_enabled {
        script_host.set_overlay_ui(Some(Arc::clone(rt.bridge.overlay_ui())));
        let _ = crate::notices::NoticeQueue::register_overlay_panel(
            Arc::clone(&rt.notices),
            rt.bridge.overlay_ui(),
        );
    }
    script_host.set_content(Some(Arc::new(rt.content.without_mods(&rt.disabled_mods))));
    {
        let notices_for_toast = Arc::clone(&rt.notices);
        script_host.set_toast_sink(Some(Arc::new(move |mod_id, title, message| {
            let text = if title.is_empty() {
                message.to_owned()
            } else {
                format!("{title}: {message}")
            };
            let frame = notices_for_toast.current_frame();
            notices_for_toast.push(
                "TOAST",
                Some(mod_id.to_owned()),
                crate::notices::NoticeSeverity::Info,
                text,
                frame,
            );
        })));
    }
    script_host
        .pipelines()
        .set_pinned_winners(rt.boot_cfg.pipeline_winners.clone());
    script_host
        .pipelines()
        .set_dev_mode(rt.boot_cfg.dev_hot_reload);
    script_host.set_frame_settings(fablex_script::FrameSettings {
        budget: std::time::Duration::from_micros(rt.boot_cfg.lua_frame_budget_us),
        slow_mod: std::time::Duration::from_micros(rt.boot_cfg.lua_slow_mod_us),
        throttle_slow_mods: rt.boot_cfg.lua_throttle_slow_mods,
    });
    script_host.set_supervisor_policy(fablex_script::SupervisorPolicy {
        window_frames: rt.boot_cfg.supervisor.window_frames,
        strikes_to_suspend: rt.boot_cfg.supervisor.strikes_to_suspend,
        suspend_frames: rt.boot_cfg.supervisor.suspend_frames,
        max_suspensions: rt.boot_cfg.supervisor.max_suspensions,
        forgive_frames: rt.boot_cfg.supervisor.forgive_frames,
    });
    let mut console = fablex_script::Console::new(Arc::clone(&script_host))
        .with_id_source(Arc::new(crate::console_window::AddressingIds));
    if let Some(host) = crate::addressing::active() {
        let explorer: Arc<dyn fablex_bridge_api::Explorer> =
            Arc::new(crate::explorer_window::GameExplorer::for_game(host));
        crate::explorer_window::attach(Arc::clone(&explorer));
        console = console.with_explorer(explorer);
    }
    crate::console_window::attach(console);
    // The self-test listens before any plugin or script loads, so boot-time reports count.
    crate::selftest::attach_event_bus(script_host.event_bus());

    // Native plugins load before Lua so a failing plugin disables its dependents before any
    // of their scripts run.
    let mut merged_configs = BTreeMap::new();
    for resolved in &rt.resolved_mods {
        if let Some(merged) = crate::native_loader::merged_config_toml(
            resolved.mod_dir.as_deref(),
            &cfg_override_dir,
            &resolved.mod_id,
        ) {
            merged_configs.insert(resolved.mod_id.clone(), merged);
        }
    }
    let sh_for_act = Arc::clone(&script_host);
    let mut native_plugins = NativePluginManager::new(NativeHostContext {
        event_bus: Arc::clone(script_host.event_bus()),
        cosave: Arc::clone(script_host.cosave()),
        merged_configs: Mutex::new(merged_configs),
        domain_available: domain_availability_array(&*rt.bridge),
        interop: Arc::clone(script_host.interop()),
        leases: Arc::clone(script_host.leases()),
        morphs: Arc::clone(script_host.morphs()),
        pipelines: Arc::clone(script_host.pipelines()),
        interop_state: crate::native_interop::NativeInteropState::with_save_policy(&script_host),
        pipeline_state: crate::native_pipelines::NativePipelineState::default(),
        actuator: Some(Arc::new(move |mod_id, name, args| {
            sh_for_act.actuate(mod_id, name, args)
        })),
    });
    native_plugins.set_supervisor_policy(fablex_script::SupervisorPolicy {
        window_frames: rt.boot_cfg.supervisor.window_frames,
        strikes_to_suspend: rt.boot_cfg.supervisor.strikes_to_suspend,
        suspend_frames: rt.boot_cfg.supervisor.suspend_frames,
        max_suspensions: rt.boot_cfg.supervisor.max_suspensions,
        forgive_frames: rt.boot_cfg.supervisor.forgive_frames,
    });
    native_plugins.set_notices(Arc::clone(&rt.notices));
    // Declared `provides` and `pipeline_overrides` of every mod, so native plugins can
    // register interfaces and declared strong overrides during `on_register`.
    script_host.declare_interfaces(&rt.resolved_mods);
    {
        let order: Vec<String> = rt.resolved_mods.iter().map(|m| m.mod_id.clone()).collect();
        script_host.pipelines().set_load_order(&order);
        for m in &rt.resolved_mods {
            script_host
                .pipelines()
                .set_declared_overrides(&m.mod_id, m.manifest.pipeline_overrides.iter().cloned());
        }
    }
    let resolved_mods = rt.resolved_mods.clone();
    let disabled_before_plugins = rt.disabled_mods.len();
    let skip_native_plugins = matches!(
        rt.effective_safe_mode,
        BootSafeMode::NoMods | BootSafeMode::NoNative
    );
    for resolved in &resolved_mods {
        if rt.disabled_mods.contains(&resolved.mod_id) {
            continue;
        }
        let (Some(mod_dir), Some(tiers)) = (&resolved.mod_dir, &resolved.manifest.tiers) else {
            continue;
        };
        if skip_native_plugins {
            if !tiers.plugins.is_empty() {
                let code = if rt.boot_loop_guarded {
                    "FX-W080"
                } else {
                    "FX-W081"
                };
                rt.disabled_codes
                    .entry(resolved.mod_id.clone())
                    .or_default()
                    .push(code.to_owned());
                rt.log(
                    &serde_json::json!({
                        "code": code,
                        "level": "warn",
                        "component": "fablex-stage",
                        "mod_id": resolved.mod_id,
                        "message": format!(
                            "Skipped {} native plugin(s) for mod '{}' ({})",
                            tiers.plugins.len(),
                            resolved.mod_id,
                            if rt.boot_loop_guarded {
                                "boot-loop guard"
                            } else {
                                "boot safe mode"
                            }
                        ),
                    })
                    .to_string(),
                );
            }
            continue;
        }
        for rel_dll in &tiers.plugins {
            let dll_path = mod_dir.join(rel_dll.as_str());
            rt.log(
                &serde_json::json!({
                    "code": "FX-I010",
                    "level": "info",
                    "component": "fablex-stage",
                    "mod_id": resolved.mod_id,
                    "plugin": dll_path.to_string_lossy(),
                })
                .to_string(),
            );
            if let Err(err) = native_plugins.load_plugin(&resolved.mod_id, &dll_path) {
                // Disable this mod and everything that requires it; keep the rest.
                for id in dependents_closure(&resolved.mod_id, &resolved_mods) {
                    if !rt.disabled_mods.insert(id.clone()) {
                        continue;
                    }
                    native_plugins.unload_mod(&id);
                    let (codes, reason) = if id == resolved.mod_id {
                        (
                            vec!["FX-E406".to_owned()],
                            format!("native plugin '{}' failed: {err}", dll_path.display()),
                        )
                    } else {
                        (
                            vec!["FX-E102".to_owned()],
                            format!("requires '{}', which was disabled", resolved.mod_id),
                        )
                    };
                    rt.disabled_codes.insert(id.clone(), codes.clone());
                    rt.disabled_reasons.insert(id.clone(), reason.clone());
                    rt.log(&mod_disabled_log_line(&id, &codes, &reason));
                }
                break;
            }
        }
    }

    // Stage 0 already mounted every enabled mod's data patches and VFS files. If a plugin
    // failure disabled mods here, remount without them so the game never reads half a mod.
    if rt.disabled_mods.len() != disabled_before_plugins {
        tx = remount_without_disabled(rt, tx);
    }

    // Tier 2 Lua 5.4 VMs (with per-mod quarantine isolation) for enabled mods.
    let lua_mods: Vec<ResolvedMod> = resolved_mods
        .iter()
        .filter(|m| !rt.disabled_mods.contains(&m.mod_id))
        .cloned()
        .collect();
    script_host.load_resolved_mods(&lua_mods, Some(&mut tx));
    let (boot_diags, script_diag_seq) = script_host.diagnostics_since(0);
    for diag in boot_diags {
        rt.log(&script_diagnostic_log_line(&diag));
    }
    let (boot_logs, script_log_cursor) = script_host.logs_since(0);
    for entry in boot_logs {
        crate::runtime_log::enqueue_mod_log("lua", &entry.mod_id, entry.level, &entry.message);
    }

    // USVFS-safe PollWatcher hot-reloader (supporting `real_path`): developers only.
    let hot_reloader = if rt.boot_cfg.dev_hot_reload {
        let lo_file = load_order_if_present(&mods_dir);
        let resolved_dirs: Vec<(String, PathBuf)> = lua_mods
            .iter()
            .filter_map(|m| m.mod_dir.as_ref().map(|d| (m.mod_id.clone(), d.clone())))
            .collect();
        let watch_roots =
            HotReloader::resolve_watch_roots(&mods_dir, lo_file.as_ref(), &resolved_dirs);
        HotReloader::start(&mods_dir, watch_roots).ok()
    } else {
        None
    };

    rt.transaction_log = Some(tx);
    rt.live = Some(LiveRuntime {
        script_host: Arc::clone(&script_host),
        cosave,
        empty_store,
        native_plugins,
        hot_reloader,
        script_diag_seq,
        script_log_cursor,
    });
    update_crashwatch_snapshots(rt);

    // Optional mod settings menu (overlay window; native pause-menu adapter once one exists).
    let menu_catalog = build_settings_mod_catalog(rt);
    let build_label = format!(
        "{} (steam_build_id={})",
        rt.identity.info.exe_version, rt.identity.info.steam_build_id
    );
    let (menu_outcome, menu_warning) = crate::settings_menu::install_from_config(
        &mods_dir,
        rt.flags.overlay_enabled,
        &rt.bridge,
        &script_host,
        menu_catalog,
        build_label,
        Arc::clone(&rt.notices),
        None,
    );
    if let Some(w) = menu_warning {
        rt.log(
            &serde_json::json!({"level": "warn", "component": "settings-menu", "message": w})
                .to_string(),
        );
    }
    rt.log(
        &serde_json::json!({
            "level": "info",
            "component": "settings-menu",
            "message": format!("{menu_outcome:?}"),
        })
        .to_string(),
    );

    // Lifecycle: the renderer is up and every mod is loaded; the world is not loaded yet.
    let _ = script_host.dispatch_lifecycle_global("on_init", None);
    let mut pre_ctx = HookContext::new(HookPoint::WorldPreInit);
    script_host.dispatch_hook(&HookPoint::WorldPreInit, &mut pre_ctx);
    rt.bridge
        .dispatch_hook(HookPoint::WorldPreInit, &mut pre_ctx);
    let _ = script_host.dispatch_lifecycle_global("on_world_pre_init", None);
    if let Some(ref live) = rt.live {
        live.native_plugins.fire_world_pre_init();
    }
    drain_script_logs_and_diagnostics_locked(rt);

    if rt.flags.recon_enabled {
        if let Err(err) = rt.bridge.recon().write_report_json() {
            warn!("Failed writing recon_report.json during boot: {err}");
        }
    }
    // Reconcile any `.fablex.pending` co-saves left behind in `lifecycle.save_dir` from an
    // interrupted previous session, and activate the Level 0 zero-alloc save-folder observer.
    if let Some(save_dir) = rt
        .boot_cfg
        .lifecycle_save_dir
        .clone()
        .filter(|_| !rt.in_recovery())
    {
        let expanded = PathBuf::from(crate::lifecycle::expand_env(&save_dir));
        fablex_bridge_api::level0_save_observer().set_save_dir(Some(&expanded));
        discover_pending_cosaves_in_dir(rt, &expanded);
        reconcile_pending_cosaves_locked(rt, true);
    } else {
        fablex_bridge_api::level0_save_observer().set_save_dir(None);
    }
    set_stage(BootStage::Running);
    // Write `FableExtMods/_runtime/logs/last_boot.json` (`#276`) so `fablex doctor` and crash
    // bundles can compare the last completed Stage 1 boot against `proxy_boot.txt`.
    let loaded_mods: Vec<String> = rt
        .resolved_mods
        .iter()
        .filter(|m| !rt.disabled_mods.contains(&m.mod_id))
        .map(|m| m.mod_id.clone())
        .collect();
    let ts_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    crate::boot_state::write_last_boot(
        &rt.mods_dir,
        &crate::boot_state::LastBootRecord {
            schema: crate::boot_state::LAST_BOOT_SCHEMA.to_owned(),
            ts_unix,
            fablex_version: env!("CARGO_PKG_VERSION").to_owned(),
            fablex_commit: crate::boot_state::build_commit_hash(),
            runtime: rt.flags.core_runtime.active.as_str().to_owned(),
            exe: rt.exe_name.clone(),
            game_version: (!rt.identity.info.exe_version.is_empty())
                .then(|| rt.identity.info.exe_version.clone()),
            exe_sha256: rt.identity.info.exe_sha256.clone(),
            stage1_trigger: trigger.to_owned(),
            safe_mode: rt.effective_safe_mode.as_str().to_owned(),
            boot_loop_guarded: rt.boot_loop_guarded,
            boot_loop_unfinished_starts: rt.boot_loop_unfinished_starts,
            loaded_mods,
            disabled_mods: rt.disabled_codes.clone(),
        },
    );
    info!("FableExt Stage 1 complete ({trigger})");
    crate::runtime_log::flush_active();
}

fn spawn_stage1_fallback(generation: u64, after: Duration) {
    let _ = std::thread::Builder::new()
        .name("fablex-stage1-fallback".to_owned())
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            let deadline = Instant::now() + after;
            while Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(200));
                if BOOT_GENERATION.load(Ordering::Acquire) != generation
                    || boot_stage() != BootStage::Stage0
                {
                    return;
                }
            }
            let mut slot = lock_runtime();
            if BOOT_GENERATION.load(Ordering::Acquire) != generation {
                return;
            }
            if let Some(rt) = slot.as_mut() {
                if rt.live.is_none() {
                    rt.log(
                        &serde_json::json!({
                            "code": "FX-W003",
                            "level": "warn",
                            "component": "fablex-stage",
                            "message": "No DX12 Present seen; running Stage 1 without a frame hook. Scripts will not tick until a Present is seen.",
                            "after_seconds": after.as_secs(),
                        })
                        .to_string(),
                    );
                    boot_stage1_locked(rt, "fallback-timer");
                }
            }
        });
}

/// Active tick source (`0 = Present`, `1 = GameUpdate`, `#271`).
static ACTIVE_TICK_SOURCE: AtomicU8 = AtomicU8::new(0);
/// Non-overlapping guard ensuring ticks from different sources or threads never overlap (`#271`).
static TICK_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

struct TickInFlightGuard;

impl TickInFlightGuard {
    fn try_acquire() -> Option<Self> {
        TICK_IN_FLIGHT
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for TickInFlightGuard {
    fn drop(&mut self) {
        TICK_IN_FLIGHT.store(false, Ordering::Release);
    }
}

/// Returns which tick source currently drives per-frame ticks (`#271`).
#[must_use]
pub fn active_tick_source() -> TickSource {
    match ACTIVE_TICK_SOURCE.load(Ordering::Acquire) {
        1 => TickSource::GameUpdate,
        _ => TickSource::Present,
    }
}

/// Switches which tick source drives per-frame ticks (`#271`).
pub fn set_active_tick_source(source: TickSource) {
    let raw = match source {
        TickSource::Present => 0,
        TickSource::GameUpdate => 1,
    };
    ACTIVE_TICK_SOURCE.store(raw, Ordering::Release);
}

/// Drives one frame tick from `source` (`Present` or `GameUpdate`, `#271`).
///
/// Returns `false` if `source` is not the active tick source or if another tick is already in
/// flight (guaranteeing ticks from the two sources can never overlap).
pub fn on_tick_from_source(source: TickSource, dt_seconds: f32) -> bool {
    if active_tick_source() != source {
        return false;
    }
    let Some(_in_flight) = TickInFlightGuard::try_acquire() else {
        return false;
    };
    if let Some(ran) = crate::sledgehammer_boot::on_source_tick(source, dt_seconds) {
        return ran;
    }
    // Never block the frame thread on the runtime lock: skip the frame if it is busy.
    let mut slot = match runtime_lock().try_lock() {
        Ok(guard) => guard,
        Err(TryLockError::Poisoned(p)) => p.into_inner(),
        Err(TryLockError::WouldBlock) => return false,
    };
    let Some(rt) = slot.as_mut().filter(|rt| !rt.exited) else {
        return false;
    };
    if rt.live.is_none() {
        boot_stage1_locked(rt, source.as_str());
    }
    tick_locked(rt, dt_seconds);
    true
}

/// Frame callback installed on the bridge's Present hook.
fn on_present_frame(dt_seconds: f32) {
    let _ = on_tick_from_source(TickSource::Present, dt_seconds);
}

/// Exit callback installed on the bridge's `ExitProcess` hook (`#272`).
///
/// Applies queued lifecycle events (so a last-frame save writes its co-save), runs
/// `on_shutdown`, flushes logs and co-saves, and returns without unhooking or unloading
/// native plugins while other game threads may still be inside them.
fn on_process_exit() {
    let _ = process_exit_locked();
}

/// Process-exit path shared by both `[core] runtime = "fablex"` and `"sledgehammer"` (`#272`).
///
/// Gives an in-flight frame up to two seconds to release the runtime lock; if the lock stays
/// busy, skips the exit work so the game never hangs on quit. Never removes hooks or unloads
/// native plugins (leaving full teardown to [`shutdown_runtime_locked`] for in-process tests).
pub(crate) fn process_exit_locked() -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut guard = loop {
        match runtime_lock().try_lock() {
            Ok(g) => break g,
            Err(TryLockError::Poisoned(p)) => break p.into_inner(),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(TryLockError::WouldBlock) => return false,
        }
    };

    let pre_exit_stage = BOOT_STAGE.load(Ordering::Acquire);
    BOOT_GENERATION.fetch_add(1, Ordering::AcqRel);
    set_stage(BootStage::NotBooted);
    set_active_tick_source(TickSource::Present);
    crate::lifecycle::clear_game_update();
    fablex_bridge_api::level0_save_observer().set_save_dir(None);
    crate::selftest::stop();

    if let Some(rt) = guard.as_mut() {
        if rt.exited {
            return true;
        }
        rt.exited = true;
        rt.log(
            &serde_json::json!({
                "code": "FX-I006",
                "level": "info",
                "component": "fablex-stage",
                "message": "The game called ExitProcess",
                "exit_code": frame::exit_code(),
                "stage": pre_exit_stage,
            })
            .to_string(),
        );
        if rt.live.is_some() {
            // Apply any lifecycle event queued on the game's last frame (such as save-on-quit)
            // so `on_save` runs and the co-save is written before the process terminates.
            apply_lifecycle_events_locked(rt);
            if !rt.pending_saves.is_empty() {
                reconcile_pending_cosaves_locked(rt, true);
            }
            if let Some(ref live) = rt.live {
                let _ = live
                    .script_host
                    .dispatch_lifecycle_global("on_shutdown", None);
            }
            drain_script_logs_and_diagnostics_locked(rt);
        }
    }
    drop(guard);
    crate::runtime_log::flush_active();
    true
}

/// Logs `FX-I006`. Gives a frame in flight up to two seconds to finish; returns `false`
/// when the runtime lock stayed busy, so the caller doesn't hang the exit on it.
#[allow(dead_code)]
pub(crate) fn log_process_exit() -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match runtime_lock().try_lock() {
            Ok(guard) => {
                if let Some(rt) = guard.as_ref() {
                    rt.log(
                        &serde_json::json!({
                            "code": "FX-I006",
                            "level": "info",
                            "component": "fablex-stage",
                            "message": "The game called ExitProcess",
                            "exit_code": frame::exit_code(),
                            "stage": BOOT_STAGE.load(Ordering::Acquire),
                        })
                        .to_string(),
                    );
                }
                drop(guard);
                break;
            }
            Err(TryLockError::Poisoned(_)) => break,
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(TryLockError::WouldBlock) => return false,
        }
    }
    true
}

/// Executes one runtime frame: hot reload, Lua tick, native tick, world-ready fallback.
///
/// Runs Stage 1 first if it has not run yet. Returns `ErrNotFound` before Stage 0.
pub fn tick_runtime(dt_seconds: f32) -> FablexStatus {
    if let Some(status) = crate::sledgehammer_boot::tick(dt_seconds) {
        return status;
    }
    let mut slot = lock_runtime();
    let Some(rt) = slot.as_mut().filter(|rt| !rt.exited) else {
        return FablexStatus::ErrNotFound;
    };
    if rt.live.is_none() {
        boot_stage1_locked(rt, "tick");
    }
    tick_locked(rt, dt_seconds);
    FablexStatus::Ok
}

pub(crate) fn tick_locked(rt: &mut StageRuntime, dt_seconds: f32) {
    if rt.live.is_none() || rt.exited {
        return;
    }
    apply_lifecycle_events_locked(rt);
    if !rt.pending_saves.is_empty() {
        reconcile_pending_cosaves_locked(rt, false);
    }
    let Some(live) = rt.live.as_mut() else {
        return;
    };
    rt.frames_ticked += 1;
    fablex_bridge_api::breadcrumbs::set_current_frame(rt.frames_ticked as u32);

    // The game can install its own crash handler after Stage 0; keep ours on top
    // (it chains to theirs). One SetUnhandledExceptionFilter call per frame at first, then per second.
    if rt.frames_ticked <= 120 || rt.frames_ticked % 60 == 1 {
        if let Some(cw) = rt.crashwatch.as_ref() {
            if cw.reassert_filter() {
                let line = serde_json::json!({
                    "code": "FX-I007",
                    "level": "info",
                    "component": "fablex-crashwatch",
                    "message": "The game installed its own crash handler; FableExt's crash capture runs first and then hands over to it",
                    "frame": rt.frames_ticked,
                })
                .to_string();
                emit_log(&rt.mods_dir, rt.crashwatch.as_ref(), &line);
            }
        }
    }

    if let Some(ref mut reloader) = live.hot_reloader {
        let events = reloader.process_reloads(&live.script_host);
        for (mod_id, ok) in events {
            let msg = if ok {
                format!("Hot-reloaded Lua scripts for '{mod_id}'")
            } else if live.script_host.is_save_disabled(&mod_id) {
                format!("Skipped reload of '{mod_id}' because it is disabled for this save. Retry after loading a compatible save.")
            } else {
                format!("Hot-reload failed for '{mod_id}'; previous version kept running")
            };
            let line = serde_json::json!({
                "code": if ok { "FX-I020" } else { "FX-E401" },
                "level": if ok { "info" } else { "error" },
                "component": "fablex-hot-reload",
                "mod_id": mod_id,
                "reloaded": ok,
                "message": msg,
            })
            .to_string();
            emit_log(&rt.mods_dir, rt.crashwatch.as_ref(), &line);
            rt.notices.push(
                if ok { "FX-I020" } else { "FX-E401" },
                Some(mod_id),
                if ok {
                    crate::notices::NoticeSeverity::Info
                } else {
                    crate::notices::NoticeSeverity::Error
                },
                msg,
                rt.frames_ticked,
            );
        }
    }

    // Advance co-save journal frame counter before scripts run this frame.
    {
        let mut store = live.cosave.lock().unwrap_or_else(|e| e.into_inner());
        let next_frame = store.current_frame().saturating_add(1);
        store.set_current_frame(next_frame);
    }

    // Lua: `tick` hooks, `on_tick`, timers and tasks, inside the shared frame budget.
    rt.notices.set_frame(rt.frames_ticked);
    let frame = live.script_host.run_frame(dt_seconds);
    for ev in &frame.events {
        emit_log(
            &rt.mods_dir,
            rt.crashwatch.as_ref(),
            &frame_event_log_line(ev),
        );
        match ev {
            fablex_script::FrameEvent::ModSuspended {
                mod_id,
                until_frame,
                cause,
            } => {
                rt.notices.push(
                    "FX-W430",
                    Some(mod_id.clone()),
                    crate::notices::NoticeSeverity::Warn,
                    format!(
                        "Mod '{mod_id}' suspended until frame {until_frame} after repeated {} faults",
                        cause.as_str()
                    ),
                    rt.frames_ticked,
                );
            }
            fablex_script::FrameEvent::ModResumed { mod_id } => {
                rt.notices.push(
                    "FX-I430",
                    Some(mod_id.clone()),
                    crate::notices::NoticeSeverity::Info,
                    format!("Mod '{mod_id}' resumed after temporary fault suspension"),
                    rt.frames_ticked,
                );
            }
            fablex_script::FrameEvent::TickOverBudget {
                mod_id,
                quarantined: true,
                ..
            } => {
                rt.notices.push(
                    "FX-E402",
                    Some(mod_id.clone()),
                    crate::notices::NoticeSeverity::Error,
                    format!("Mod '{mod_id}' quarantined after repeated per-tick budget overruns"),
                    rt.frames_ticked,
                );
            }
            _ => {}
        }
    }
    let mut hook_ctx = HookContext::tick(dt_seconds);
    rt.bridge.dispatch_hook(HookPoint::Tick, &mut hook_ctx);
    live.native_plugins
        .tick_all_at_frame(rt.frames_ticked, dt_seconds);

    // Who holds which lease, so a crash bundle's recent log shows it. At most once a second.
    if rt.frames_ticked.is_multiple_of(60) {
        let leases = live.script_host.leases();
        let generation = leases.generation();
        if generation != rt.leases_logged {
            rt.leases_logged = generation;
            let (active, more) = leases.summary(360);
            let line = serde_json::json!({
                "level": "debug",
                "component": "fablex-leases",
                "frame": rt.frames_ticked,
                "active": active,
                "more": more,
            })
            .to_string();
            emit_log(&rt.mods_dir, rt.crashwatch.as_ref(), &line);
        }
    }

    if rt.world_ready_count == 0 {
        if let Some(n) = rt.boot_cfg.dev_world_ready_after_frames {
            if rt.frames_ticked >= n {
                fire_world_ready_locked(rt, "dev.world_ready_after_frames");
            }
        }
    }

    // Console input typed last frame runs here, inside the runtime lock like all Lua.
    crate::console_window::tick(
        rt.bridge
            .overlay_ui()
            .is_window_open(crate::console_window::CONSOLE_WINDOW_ID),
    );

    // Drain runtime Lua diagnostics (errors, quarantines) and `fablex.log.*` lines to
    // `fablex.jsonl` every tick so post-boot failures reach the log file immediately (#268).
    drain_script_logs_and_diagnostics_locked(rt);

    // One good frame with mods enabled clears the boot-loop guard (`#277`).
    if !rt.boot_health_cleared
        && rt.frames_ticked >= 1
        && rt.effective_safe_mode != BootSafeMode::NoMods
    {
        crate::boot_state::mark_boot_healthy(&rt.mods_dir);
        rt.boot_health_cleared = true;
    }

    if crate::selftest::is_active() {
        selftest_tick_locked(rt, dt_seconds);
    }
}

fn script_diagnostic_log_line(diag: &fablex_scene::Diagnostic) -> String {
    serde_json::json!({
        "code": diag.code.as_str(),
        "level": diag.severity.to_string(),
        "component": "fablex-script",
        "mods": diag.mods,
        "message": diag.what,
        "why": diag.why,
        "how_to_fix": diag.how_to_fix,
    })
    .to_string()
}

fn drain_script_logs_and_diagnostics_locked(rt: &mut StageRuntime) {
    let Some(live) = rt.live.as_mut() else {
        return;
    };
    let (new_diags, next_diag_seq) = live.script_host.diagnostics_since(live.script_diag_seq);
    live.script_diag_seq = next_diag_seq;
    for diag in new_diags {
        emit_log(
            &rt.mods_dir,
            rt.crashwatch.as_ref(),
            &script_diagnostic_log_line(&diag),
        );
    }

    let (new_logs, next_log_cursor) = live.script_host.logs_since(live.script_log_cursor);
    live.script_log_cursor = next_log_cursor;
    for entry in new_logs {
        crate::runtime_log::enqueue_mod_log("lua", &entry.mod_id, entry.level, &entry.message);
    }
}

/// Set once the self-test overlay panel is registered (overlay scenario).
static SELFTEST_PANEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Stage 0 facts for the self-test runner.
fn selftest_boot_facts(
    rt: &StageRuntime,
    disabled_codes: &BTreeMap<String, Vec<String>>,
) -> crate::selftest::BootFacts {
    use crate::selftest::{STANDIN_OFFSET_ID, STANDIN_SIGNATURE_ID};
    let info = &rt.identity.info;
    let short_hash = info
        .exe_sha256
        .as_deref()
        .and_then(|h| h.get(..12))
        .unwrap_or("none");
    let mut discovered: BTreeSet<String> =
        rt.resolved_mods.iter().map(|m| m.mod_id.clone()).collect();
    discovered.extend(disabled_codes.keys().cloned());
    let addressing = crate::addressing::active();
    let addr_table = addressing.as_ref().filter(|a| a.table_loaded()).map(|a| {
        use fablex_addrlib::Addressing as _;
        a.build_info()
    });
    let source = |id: &str| {
        addressing.as_ref().map_or_else(
            || Err("address library not active".to_owned()),
            |a| a.resolved_source(id),
        )
    };
    crate::selftest::BootFacts {
        exe: current_exe_file_name(),
        build_identified: !rt.identity.is_unknown(),
        build_label: format!(
            "exe_sha256={short_hash}..., steam_app_id={}, steam_build_id={}, exe_version={}",
            info.steam_app_id, info.steam_build_id, info.exe_version
        ),
        disabled: disabled_codes.clone(),
        discovered,
        addr_table,
        addr_offset: source(STANDIN_OFFSET_ID),
        addr_signature: source(STANDIN_SIGNATURE_ID),
        proxy_boot_path: std::env::var("FABLEX_PROXY_BOOT").ok(),
        safety_codes: rt.safety.reasons.iter().map(|r| r.code.clone()).collect(),
    }
}

/// Feeds one tick to the self-test runner (runtime lock held).
fn selftest_tick_locked(rt: &StageRuntime, dt_seconds: f32) {
    use crate::selftest::{Deferred, LUA_MOD_ID, NATIVE_MOD_ID};
    let Some(live) = rt.live.as_ref() else {
        return;
    };
    let lua_status = live.script_host.mod_status(LUA_MOD_ID);
    let lua_rev = if lua_status == Some(fablex_script::ModVmStatus::Active) {
        live.script_host
            .eval_json_in_mod(LUA_MOD_ID, "=selftest_rev", "return SELFTEST_REV")
            .ok()
            .and_then(|v| v.as_i64())
    } else {
        None
    };
    let facts = crate::selftest::TickFacts {
        frames_ticked: rt.frames_ticked,
        frames_presented: frame::frames_presented(),
        dt_seconds,
        stage1_trigger: rt.stage1_trigger.clone(),
        lua_mod_active: lua_status.map(|s| s == fablex_script::ModVmStatus::Active),
        native_loaded: live
            .native_plugins
            .loaded_mod_ids()
            .iter()
            .any(|m| m == NATIVE_MOD_ID),
        world_ready_count: rt.world_ready_count,
        world_ready_source: rt.world_ready_source.clone(),
        world_hook_bound: rt.lifecycle.world_bound(),
        hot_reload_enabled: rt.boot_cfg.dev_hot_reload,
        lua_mod_dir: rt
            .resolved_mods
            .iter()
            .find(|m| m.mod_id == LUA_MOD_ID)
            .and_then(|m| m.mod_dir.clone()),
        lua_rev,
    };
    if rt.flags.overlay_enabled && !SELFTEST_PANEL.swap(true, Ordering::AcqRel) {
        // Something visible for the manual overlay check: a small panel with a frame
        // counter (a stuck counter on screen means generated frames reuse an old overlay).
        use fablex_bridge_api::FableUiBridge as _;
        let cb: fablex_bridge_api::UiDrawCallback = Arc::new(|ctx| {
            ctx.commands
                .push("FableExt self-test: overlay is drawing".to_owned());
            ctx.commands.push(format!(
                "overlay frame {}  ({}x{}{})",
                ctx.frame_index,
                ctx.viewport_width,
                ctx.viewport_height,
                if ctx.hdr_active { ", HDR" } else { "" }
            ));
        });
        let _ = rt.bridge.overlay_ui().register_panel(
            crate::selftest::RUNNER_MOD_ID,
            "FableExt self-test",
            cb,
        );
    }
    crate::console_window::selftest_step(
        rt.bridge.overlay_ui(),
        crate::console_window::SelftestFacts {
            overlay_enabled: rt.flags.overlay_enabled,
            input: rt.bridge.overlay_input_status(),
            frame: rt.frames_ticked,
        },
    );
    crate::explorer_window::selftest_step(rt.frames_ticked);
    let deferred = crate::selftest::tick(&facts);
    if crate::selftest::wants_contract() {
        // The real bridge: domains it has not implemented against the game report SKIP.
        let results = fablex_bridge_api::contract::run(
            &*rt.bridge,
            fablex_bridge_api::contract::Backing::Native,
            fablex_bridge_api::contract::Context::InGame,
        );
        crate::selftest::contract_result(&results, rt.frames_ticked);
    }
    for work in deferred {
        match work {
            Deferred::CosaveRoundtrip { save_path } => {
                let frame = rt.frames_ticked;
                // notify_game_saved/loaded take the runtime lock this tick holds, so the
                // round trip runs on its own thread once the tick returns.
                let _ = std::thread::Builder::new()
                    .name("fablex-selftest-cosave".to_owned())
                    .spawn(move || {
                        crate::selftest::cosave_result(
                            selftest_cosave_roundtrip(&save_path),
                            frame,
                        );
                    });
            }
        }
    }
}

/// Writes a scratch "game save", lets mods store co-save data through the normal save
/// path, then loads it back through the normal load path.
fn selftest_cosave_roundtrip(save_path: &Path) -> Result<String, String> {
    if let Some(parent) = save_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(save_path, b"fablex self-test scratch save\n").map_err(|e| e.to_string())?;
    let cosave = notify_game_saved(save_path)?;
    let size = fs::metadata(&cosave)
        .map_err(|e| format!("co-save not written: {e}"))?
        .len();
    if size == 0 {
        return Err("co-save file is empty".to_owned());
    }
    notify_game_loaded(save_path)?;
    Ok(format!("co-save written ({size} bytes) and read back"))
}

/// Structured log line for a frame-runner event (`FX-W410`, `FX-W411`, `FX-I411`, `FX-W412`).
fn frame_event_log_line(ev: &fablex_script::FrameEvent) -> String {
    use fablex_script::FrameEvent;
    let line = match ev {
        FrameEvent::TickOverBudget {
            mod_id,
            limit,
            strikes,
            quarantined,
        } => serde_json::json!({
            "code": "FX-W410",
            "level": "warn",
            "component": "fablex-frame",
            "mod_id": mod_id,
            "message": "Lua work went over max_instructions_per_tick and was stopped for this frame",
            "limit": limit,
            "strikes": strikes,
            "quarantined": quarantined,
        }),
        FrameEvent::SlowMod {
            mod_id,
            avg_ms,
            interval,
        } => serde_json::json!({
            "code": "FX-W411",
            "level": "warn",
            "component": "fablex-frame",
            "mod_id": mod_id,
            "message": "Lua mod is slow; throttled to run every `interval` frames",
            "avg_ms": avg_ms,
            "interval": interval,
        }),
        FrameEvent::Recovered { mod_id, interval } => serde_json::json!({
            "code": "FX-I411",
            "level": "info",
            "component": "fablex-frame",
            "mod_id": mod_id,
            "message": "Lua mod is fast again",
            "interval": interval,
        }),
        FrameEvent::BudgetExceeded {
            frames_over,
            deferred_runs,
            budget_ms,
        } => serde_json::json!({
            "code": "FX-W412",
            "level": "warn",
            "component": "fablex-frame",
            "message": "Lua work went over the shared frame budget; some mods ran a frame late",
            "frames_over": frames_over,
            "deferred_runs": deferred_runs,
            "budget_ms": budget_ms,
        }),
        FrameEvent::ModSuspended {
            mod_id,
            until_frame,
            cause,
        } => serde_json::json!({
            "code": "FX-W430",
            "level": "warn",
            "component": "fablex-supervisor",
            "mod_id": mod_id,
            "until_frame": until_frame,
            "cause": cause.as_str(),
            "message": format!("Lua mod '{mod_id}' suspended until frame {until_frame} after repeated {} faults", cause.as_str()),
        }),
        FrameEvent::ModResumed { mod_id } => serde_json::json!({
            "code": "FX-I430",
            "level": "info",
            "component": "fablex-supervisor",
            "mod_id": mod_id,
            "message": format!("Lua mod '{mod_id}' resumed after temporary fault suspension"),
        }),
    };
    line.to_string()
}

/// Fires `on_world_ready` (Lua global, `WorldReady` hook point, native plugins).
///
/// Called by the game hook for "world loaded" once the address library locates it, and by
/// `fablex_notify_world_ready`. Fires again on each new world (for example loading a save).
pub fn notify_world_ready() -> FablexStatus {
    let mut slot = lock_runtime();
    let Some(rt) = slot.as_mut() else {
        return FablexStatus::ErrNotFound;
    };
    if rt.live.is_none() {
        boot_stage1_locked(rt, "world-ready");
    }
    if crate::lifecycle::has_queued_load() {
        apply_lifecycle_events_locked(rt);
    }
    fire_world_ready_locked(rt, "notify");
    FablexStatus::Ok
}

fn fire_world_ready_locked(rt: &mut StageRuntime, source: &str) {
    let Some(live) = rt.live.as_ref() else {
        return;
    };
    live.script_host.begin_world_ready();
    rt.world_ready_count += 1;
    if rt.world_ready_source.is_none() {
        rt.world_ready_source = Some(source.to_owned());
    }
    rt.log(
        &serde_json::json!({
            "code": "FX-I004",
            "level": "info",
            "component": "fablex-stage",
            "message": "World ready",
            "source": source,
            "count": rt.world_ready_count,
        })
        .to_string(),
    );
    live.native_plugins.bind_current_thread();
    let mut ctx = HookContext::new(HookPoint::WorldReady);
    live.script_host
        .dispatch_hook(&HookPoint::WorldReady, &mut ctx);
    rt.bridge.dispatch_hook(HookPoint::WorldReady, &mut ctx);
    let _ = live
        .script_host
        .dispatch_lifecycle_global("on_world_ready", None);
    live.native_plugins.fire_world_ready();
}

/// Event-bus topic emitted (to Lua and native subscribers) right before the co-save is
/// written, so mods can store their state. Payload: `{"save_path": "..."}`.
pub const TOPIC_GAME_SAVING: &str = "fablex.game.saving";
/// Event-bus topic emitted after a save's co-save has been loaded. Payload: `{"save_path": ...,
/// "had_cosave": bool}`.
pub const TOPIC_GAME_LOADED: &str = "fablex.game.loaded";

/// Parses a 64-character hex SHA-256 string into raw bytes, returning `[0; 32]` if absent/invalid.
fn parse_hex_sha256(hex: Option<&str>) -> [u8; 32] {
    let Some(s) = hex.map(str::trim) else {
        return [0u8; 32];
    };
    if s.len() != 64 {
        return [0u8; 32];
    }
    let mut out = [0u8; 32];
    for (i, chunk) in s.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let Ok(pair) = std::str::from_utf8(chunk) else {
            return [0u8; 32];
        };
        let Ok(byte) = u8::from_str_radix(pair, 16) else {
            return [0u8; 32];
        };
        out[i] = byte;
    }
    out
}

/// Computes a save file's SHA-256 digest on a dedicated worker thread so large saves never
/// block or blow the caller's stack.
fn hash_file_on_worker(path: PathBuf) -> Option<SaveHash> {
    std::thread::Builder::new()
        .name("fablex-cosave-hash".to_owned())
        .spawn(move || hash_file_sha256(&path).ok())
        .ok()
        .and_then(|handle| handle.join().ok().flatten())
}

fn file_stat_key(path: &Path) -> Option<(u64, std::time::SystemTime)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

fn advance_save_generation(rt: &mut StageRuntime) {
    for rec in rt.pending_saves.values_mut() {
        if rec.generation == Some(rt.save_generation) {
            rec.retired_stat = file_stat_key(&rec.save_path);
            // The engine already loaded another world. Only its load path may
            // restore inventory now, even on a return to this very same slot.
            rec.stripped_mod_items.clear();
        }
    }
    rt.recovery_source = None;
    rt.save_generation += 1;
}

// Different game extensions can share one sidecar. Match transactions by the
// destination, including the usual Windows drive/filename case differences.
fn save_key(path: &Path) -> PathBuf {
    path_key(&cosave_path_for_save(path))
}

// Resolve directory aliases only. A final symlink is never its target's identity.
fn resolved_entry(path: &Path) -> std::io::Result<PathBuf> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("missing co-save filename"))?;
    Ok(fs::canonicalize(parent)?.join(name))
}

fn path_key(path: &Path) -> PathBuf {
    normalized_key(resolved_entry(path).unwrap_or_else(|_| path.to_owned()))
}

fn normalized_key(key: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if let Some(s) = key.to_str() {
        return PathBuf::from(s.trim_start_matches(r"\\?\").to_lowercase());
    }
    key
}

// Different extensions may address a single sidecar, but never the same write.
fn other_slot_pending(rt: &StageRuntime, path: &Path) -> bool {
    rt.pending_saves
        .get(&save_key(path))
        .is_some_and(|rec| path_key(&rec.save_path) != path_key(path))
}

// Both entries come from the same directory scan. Resolve no parents here.
fn sibling_key(path: &Path) -> PathBuf {
    normalized_key(PathBuf::from(path.file_name().unwrap_or_default()))
}

fn is_save_candidate(path: &Path, sidecar_name: &Path) -> bool {
    let name = sibling_key(path);
    name != sidecar_name && cosave_path_for_save(&name) == sidecar_name
}

// A pending header from another run does not record the game file extension.
fn unambiguous_slot(path: &Path) -> bool {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    let Some(name) = path.file_name() else {
        return false;
    };
    let expected = normalized_key(PathBuf::from(name));
    let sidecar = cosave_path_for_save(&expected);
    for entry in entries {
        let Ok(entry) = entry else { return false };
        let sibling = entry.path();
        if is_save_candidate(&sibling, &sidecar)
            && sibling_key(&sibling) != expected
            && !sibling.is_dir()
        {
            return false;
        }
    }
    true
}

// Never replace an earlier recovery file, even if it appeared after inspection.
// Co-save writes atomically replace the primary, so an unread hard link also
// survives a cancelled capture without taking the old pair out of service.
fn link_backup(path: &Path, backup: &Path) -> std::io::Result<()> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(std::io::Error::other("expected a regular co-save file"));
    }
    #[cfg(test)]
    if FAIL_NEXT_BACKUP_LINK.replace(false) {
        return Err(std::io::ErrorKind::Unsupported.into());
    }
    fs::hard_link(path, backup)
}

fn preserve_before_write(rt: &mut StageRuntime, path: &Path) -> Result<(), String> {
    let resolved =
        resolved_entry(path).map_err(|e| format!("Cannot identify co-save destination: {e}"))?;
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => {
            return Err("Refusing to replace a non-regular co-save.".into())
        }
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err.to_string()),
        _ => {}
    }
    let key = normalized_key(resolved);
    let Some(&extension) = rt.recovery_backups.get(&key) else {
        return Ok(());
    };
    let backup = path.with_extension(extension);
    let result = link_backup(path, &backup).and_then(|()| {
        if extension == "fablex.corrupt" {
            fs::remove_file(path)?;
        }
        Ok(())
    });
    if let Err(err) = result {
        let message = format!(
            "Could not preserve co-save backup '{}': {err}. Write skipped.",
            backup.display()
        );
        rt.log(
            &serde_json::json!({
                "code": "FX-E403", "level": "error", "component": "fablex-cosave",
                "path": path.to_string_lossy(), "message": message,
            })
            .to_string(),
        );
        return Err(message);
    }
    rt.recovery_backups.remove(&key);
    Ok(())
}

const PENDING_COLLISION: &str = "Cannot safely recover .fablex.pending alongside .fablex.pending.unread. Please archive both files together before retrying.";

fn pending_backup_blocked(pending: &Path) -> bool {
    !matches!(
        fs::symlink_metadata(pending.with_extension("pending.unread")),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound
    )
}

// Reopen the directory entries after syncing: the writer's handle can still
// point to an old file after another process has replaced its name.
fn verify_pending_bytes(path: &Path, expected: &[u8]) -> std::io::Result<()> {
    use std::io::{Error, Read};
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() != expected.len() as u64 {
        return Err(Error::other(
            "Pending co-save or backup changed during retirement",
        ));
    }
    let mut file = fs::File::open(path)?;
    let mut buffer = [0_u8; 8192];
    for chunk in expected.chunks(buffer.len()) {
        let actual = &mut buffer[..chunk.len()];
        file.read_exact(actual)?;
        if actual != chunk {
            return Err(Error::other("Pending co-save or backup bytes changed"));
        }
    }
    if file.read(&mut buffer[..1])? != 0 {
        return Err(Error::other(
            "Pending co-save or backup grew during retirement",
        ));
    }
    Ok(())
}

impl PendingSaveRecord {
    fn from_disk(save_path: &Path) -> Result<Self, CoSaveError> {
        let pending_path = pending_cosave_path_for_save(save_path);
        let sidecar_path = cosave_path_for_save(save_path);
        let hdr = CoSaveStore::read_header_from_file(&pending_path)?;
        Ok(Self {
            generation: None,
            retired_stat: None,
            pending_header: hdr,
            previous_sidecar: CoSaveStore::read_header_from_file(&sidecar_path).ok(),
            save_path: save_path.to_path_buf(),
            pending_path,
            sidecar_path,
            replaces: hdr.replaces,
            last_stat: None,
            stripped_mod_items: Vec::new(),
        })
    }

    // The game bytes still match the pre-save hash. Only remove our own
    // validated snapshot. Preserve crash leftovers outside discovery.
    fn discard_unchanged(&self) -> Result<bool, String> {
        if self.pending_header.version != fablex_sdk::COSAVE_FORMAT_VERSION
            || self.pending_header.save_hash.is_some()
            || (self.generation.is_none()
                && self
                    .previous_sidecar
                    .is_some_and(|h| h.save_hash != self.replaces))
        {
            return Ok(false);
        }
        let (validated, _) = CoSaveStore::load_from_file_with_header(&self.pending_path)
            .map_err(|e| e.to_string())?;
        if validated != self.pending_header || !self.files_match() {
            return Err("Pending co-save or destination changed during discard.".into());
        }
        if self.generation.is_some() {
            fs::remove_file(&self.pending_path).map_err(|e| e.to_string())?;
        } else {
            self.park_pending().map_err(|e| e.to_string())?;
        }
        Ok(true)
    }

    fn is_live(&self, rt: &StageRuntime) -> bool {
        self.generation == Some(rt.save_generation)
    }

    fn files_match(&self) -> bool {
        self.pending_header.is_pending()
            && fs::symlink_metadata(&self.pending_path).is_ok_and(|meta| meta.is_file())
            && CoSaveStore::read_header_from_file(&self.pending_path).ok()
                == Some(self.pending_header)
            && match CoSaveStore::read_header_from_file(&self.sidecar_path) {
                Ok(header) => Some(header) == self.previous_sidecar,
                Err(CoSaveError::Io { source, .. })
                    if source.kind() == std::io::ErrorKind::NotFound =>
                {
                    self.previous_sidecar.is_none()
                }
                Err(_) => false,
            }
    }

    fn can_recover(&self) -> bool {
        if !self.files_match() {
            return false;
        }
        if self.generation.is_none() {
            // An earlier attempt to retire this snapshot may have failed at
            // either link or unlink. Across restarts we cannot distinguish it
            // from a later interrupted write. Never bind either automatically.
            return !pending_backup_blocked(&self.pending_path);
        }
        if self.retired_stat.is_some() && self.retired_stat == file_stat_key(&self.save_path) {
            return true;
        }
        // This is our snapshot, but the slot changed again after the load.
        // Keep the bytes outside boot discovery. Never replace a recovery file.
        let _ = self.park_pending();
        false
    }

    fn park_pending(&self) -> std::io::Result<()> {
        let kept = self.pending_path.with_extension("pending.unread");
        if let Err(err) = link_backup(&self.pending_path, &kept) {
            if pending_backup_blocked(&self.pending_path) {
                return Err(err);
            }
            // FAT and some sync folders do not support links. Copy the exact
            // validated bytes, without reserializing or replacing a backup.
            self.copy_pending(&kept)?;
        }
        fs::remove_file(&self.pending_path)
    }

    fn copy_pending(&self, kept: &Path) -> std::io::Result<()> {
        use std::io::{Error, Read, Write};
        if !self.files_match() {
            return Err(Error::other("Pending co-save changed before retirement"));
        }
        let mut bytes = Vec::new();
        fs::File::open(&self.pending_path)?
            .take(fablex_sdk::MAX_COSAVE_FILE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        CoSaveStore::from_bytes(&bytes).map_err(Error::other)?;
        if CoSaveStore::read_header_from_bytes(&bytes).map_err(Error::other)? != self.pending_header
        {
            return Err(Error::other("Pending co-save changed during retirement"));
        }
        let mut backup = fs::File::create_new(kept)?;
        // Never unlink by backup name on failure. It might already belong to
        // another writer, and even a partial copy blocks automatic adoption.
        backup.write_all(&bytes)?;
        backup.sync_all()?;
        drop(backup);
        #[cfg(test)]
        if let Some(after_sync) = AFTER_PENDING_SYNC.take() {
            after_sync(kept);
        }
        if !self.files_match() {
            return Err(Error::other("Pending co-save changed after backup"));
        }
        verify_pending_bytes(kept, &bytes)?;
        verify_pending_bytes(&self.pending_path, &bytes)
    }

    fn restore_items(&mut self, rt: &mut StageRuntime) {
        let items = std::mem::take(&mut self.stripped_mod_items);
        if items.is_empty() || !self.is_live(rt) {
            return;
        }
        // One outstanding write owns the shared strip. Transfer it until the
        // last live write finishes. Loads drop the old generation's items.
        if let Some(other) = rt
            .pending_saves
            .values_mut()
            .find(|r| r.generation == self.generation)
        {
            other.stripped_mod_items = items;
        } else {
            rt.return_stripped_items(&items);
        }
    }
}

/// Scans `save_dir` for leftover `*.fablex.pending` files and queues any whose matching save
/// file exists on disk so the reconciler can bind or discard them at boot.
fn discover_pending_cosaves_in_dir(rt: &mut StageRuntime, save_dir: &Path) {
    let Ok(entries) = fs::read_dir(save_dir) else {
        return;
    };
    let mut all_files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    all_files.sort();
    for pending_path in &all_files {
        let Some(name) = pending_path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(sidecar_name) = name.strip_suffix(".pending") else {
            continue;
        };
        if !sidecar_name.ends_with(".fablex") {
            continue;
        }
        let sidecar_path = save_dir.join(sidecar_name);
        let Ok(hdr) = CoSaveStore::read_header_from_file(pending_path) else {
            continue;
        };
        let sidecar_key = sibling_key(&sidecar_path);
        let mut candidates = all_files
            .iter()
            .filter(|p| is_save_candidate(p, &sidecar_key));
        let unique = (candidates.next(), candidates.next());
        if rt.pre_recovery(&hdr) {
            if let (Some(save_path), None) = unique {
                let key = save_key(save_path);
                if !rt.pending_saves.contains_key(&key) {
                    record_skipped_save(rt, save_path, key, hash_file_on_worker(save_path.clone()));
                }
            }
            rt.log(
                &serde_json::json!({
                    "code":"FX-W060", "level":"warn", "component":"fablex-cosave",
                    "message": RECOVERY_PENDING, "path":pending_path.to_string_lossy(),
                })
                .to_string(),
            );
            continue;
        }
        if let (Some(save_path), None) = unique {
            rt.pending_saves
                .entry(save_key(save_path))
                .or_insert(PendingSaveRecord {
                    generation: None,
                    retired_stat: None,
                    pending_header: hdr,
                    previous_sidecar: CoSaveStore::read_header_from_file(&sidecar_path).ok(),
                    save_path: save_path.clone(),
                    pending_path: pending_path.clone(),
                    sidecar_path,
                    replaces: hdr.replaces,
                    last_stat: None,
                    stripped_mod_items: Vec::new(),
                });
        }
    }
}

/// Reconciles tracked `.fablex.pending` co-saves whose target game save has settled on disk.
/// When `assume_settled` is `true` (boot reconciliation), binds or discards on the first look;
/// during live ticks it waits for two identical `(len, mtime)` observations before hashing.
fn reconcile_pending_cosaves_locked(rt: &mut StageRuntime, assume_settled: bool) -> usize {
    if rt.in_recovery() {
        return 0;
    }
    let keys: Vec<PathBuf> = rt.pending_saves.keys().cloned().collect();
    let mut reconciled = 0usize;
    for key in keys {
        let Some(mut rec) = rt.pending_saves.remove(&key) else {
            continue;
        };
        if !rec.pending_path.is_file() {
            rec.restore_items(rt);
            let digest = hash_file_on_worker(rec.save_path.clone());
            // A temporarily unreadable slot still needs a baseline for observer
            // replays. Only a new slot with no files can accept its first write.
            let empty_slot = digest.is_none()
                && rec.replaces.is_none()
                && rec.previous_sidecar.is_none()
                && [&rec.save_path, &rec.sidecar_path, &rec.pending_path]
                    .into_iter()
                    .all(|path| {
                        fs::symlink_metadata(path)
                            .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
                    });
            if empty_slot {
                rt.finished_saves.insert(key, None);
            } else {
                record_skipped_save(rt, &rec.save_path, key, digest);
            }
            continue;
        }
        let stat = file_stat_key(&rec.save_path);
        let settled = if assume_settled {
            stat.is_some()
        } else {
            match (rec.last_stat, stat) {
                (Some(prev), Some(curr)) if prev == curr => true,
                (_, curr) => {
                    rec.last_stat = curr;
                    false
                }
            }
        };
        if !settled {
            rt.pending_saves.insert(key, rec);
            continue;
        }
        // A before-save capture and a Level 0 capture both still owe their
        // callbacks, whether a notification or the stable poll arrives first.
        if rec.is_live(rt) {
            let save_path = rec.save_path.clone();
            rt.pending_saves.insert(key, rec);
            if game_saved_locked(rt, &save_path).is_ok() {
                reconciled += 1;
            }
            continue;
        }
        match finish_pending_snapshot(rt, rec) {
            Ok(true) => reconciled += 1,
            Ok(false) => {}
            Err(e) => rt.log(
                &serde_json::json!({
                    "code": "FX-E403", "level": "error", "component": "fablex-cosave",
                    "message": e, "path": key.to_string_lossy(),
                })
                .to_string(),
            ),
        }
    }
    reconciled
}

/// Complete only the on-disk snapshot. Both idle reconciliation and a late
/// after-save notification must take this path after a change of world.
fn finish_pending_snapshot(rt: &mut StageRuntime, rec: PendingSaveRecord) -> Result<bool, String> {
    let now_hash = hash_file_on_worker(rec.save_path.clone());
    let key = save_key(&rec.save_path);
    if rec.generation.is_none() && rt.pre_recovery(&rec.pending_header) {
        record_skipped_save(rt, &rec.save_path, key, now_hash);
        return Err(RECOVERY_PENDING.into());
    }
    debug_assert!(rec.stripped_mod_items.is_empty());
    let outcome = pairing::finalize(rec.replaces, now_hash);
    if outcome == Finalize::Wait {
        rt.pending_saves.insert(key, rec);
        return Ok(false);
    }
    // A rejected snapshot may be archived before the observer replays its
    // write. Keep the exact game path and digest independently of the files.
    let result = resolve_settled_snapshot(rt, &rec, outcome);
    if matches!(outcome, Finalize::Bind(_)) && matches!(result, Ok(true)) {
        rt.finished_saves.insert(key, now_hash);
    } else {
        record_skipped_save(rt, &rec.save_path, key, now_hash);
    }
    result
}

fn resolve_settled_snapshot(
    rt: &mut StageRuntime,
    rec: &PendingSaveRecord,
    outcome: Finalize,
) -> Result<bool, String> {
    if rec.generation.is_none() && pending_backup_blocked(&rec.pending_path) {
        return Err(PENDING_COLLISION.into());
    }
    if !rec.can_recover() || (rec.generation.is_none() && !unambiguous_slot(&rec.save_path)) {
        return Err("Pending co-save, game save or destination changed. Skipped binding.".into());
    }
    if let Finalize::Bind(hash) = outcome {
        if rec.generation.is_none() {
            let siblings = scan_sibling_cosave_headers(&rec.save_path, &rec.sidecar_path);
            if decide_pairing(
                rt,
                &rec.save_path,
                hash,
                rec.previous_sidecar,
                Some(&rec.pending_path),
                &siblings,
            ) != Pairing::AdoptPending
            {
                return Ok(false);
            }
        }
        if rec.generation.is_none() {
            protect_recovery_sidecar(rt, &rec.save_path, &rec.sidecar_path)?;
        }
        bind_preserved(rt, rec, hash)?;
        rt.log(
            &serde_json::json!({
                "code": "FX-I030", "level": "info", "component": "fablex-cosave",
                "message": "Pending co-save bound by reconciler",
                "path": rec.sidecar_path.to_string_lossy(),
            })
            .to_string(),
        );
    } else {
        return rec.discard_unchanged();
    }
    Ok(true)
}

/// Runs one reconciliation pass over pending `.fablex.pending` co-saves (returns count bound or
/// discarded).
pub fn reconcile_pending_cosaves() -> usize {
    let mut slot = lock_runtime();
    let Some(rt) = slot.as_mut() else {
        return 0;
    };
    if crate::lifecycle::has_queued_load() {
        return 0;
    }
    reconcile_pending_cosaves_locked(rt, true)
}

const RECOVERY_SKIP: &str = "Co-save skipped in no_mods recovery. Use a separate game save slot.";
const RECOVERY_PENDING: &str = "Pending co-save may predate no_mods recovery. Back up the slot and move its .fablex.pending file aside before saving again.";

// A new capture must not silently overwrite an interrupted snapshot that recovery
// made ambiguous. Never apply the cutoff to our own in-memory captures.
fn check_recovery_pending(rt: &StageRuntime, path: &Path) -> Result<(), String> {
    if rt.recovery_boundary.is_some() {
        match CoSaveStore::read_header_from_file(path) {
            Ok(header) if !rt.pre_recovery(&header) => {}
            Err(CoSaveError::Io { source, .. })
                if source.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(RECOVERY_PENDING.into()),
        }
    }
    Ok(())
}

// A normal boot may save before its first load, or save over another slot.
// Preserve the original unless this world actually restored that exact store.
// Both writers replace files atomically, so a hard link retains the old bytes.
fn protect_recovery_sidecar(
    rt: &StageRuntime,
    save_path: &Path,
    path: &Path,
) -> Result<(), String> {
    if rt.recovery_boundary.is_none() {
        return Ok(());
    }
    let header = match CoSaveStore::read_header_from_file(path) {
        Ok(header) => header,
        Err(CoSaveError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            return Ok(())
        }
        Err(err) => {
            return Err(format!(
                "Cannot verify the original co-save: {err}. Back it up and use a separate slot."
            ))
        }
    };
    if !rt.pre_recovery(&header)
        || rt
            .recovery_source
            .as_ref()
            .is_some_and(|(slot, restored)| *restored == header && *slot == path_key(save_path))
    {
        return Ok(());
    }
    let backup = path.with_extension(format!(
        "recovery-{:08x}-{:08x}.fablex.unread",
        header.header_crc32, header.body_crc32
    ));
    match fs::hard_link(path, &backup) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists
            && fs::symlink_metadata(&backup).is_ok_and(|m| m.is_file())
            && hash_file_sha256(path).ok().is_some_and(|hash| hash_file_sha256(&backup).ok() == Some(hash)) => Ok(()),
        Err(err) => Err(format!("Could not preserve the pre-recovery co-save at {}: {err}. Keep both files and use a different slot.", backup.display())),
    }
}

/// Step 1 of the two-step save protocol (Rule 4): called *before* the game writes `save_path`.
///
/// Writes the current in-memory co-save to `<save>.fablex.pending` with no save hash and with
/// `replaces` set to the SHA-256 of any save already in that slot. Runs **no Lua scripts**, so
/// it is safe on whichever thread the game initiates saving from.
/// Returns an error without creating a snapshot during no-mods recovery.
pub fn notify_game_saving(save_path: &Path) -> Result<PathBuf, String> {
    let mut slot = lock_runtime();
    let Some(rt) = slot.as_mut() else {
        return Err("runtime not booted".to_owned());
    };
    if rt.live.is_none() {
        boot_stage1_locked(rt, "game-saving");
    }
    if rt.in_recovery() {
        return Err(RECOVERY_SKIP.into());
    }
    // Draining a load could invoke Lua on the save thread. Wait for the
    // frame thread to establish the active world instead of capturing stale data.
    let result = if crate::lifecycle::has_queued_load() {
        Err("Cannot capture a save while a load is queued. Wait for the next frame.".into())
    } else {
        game_saving_locked(rt, save_path)
    };
    if result.is_err() {
        reject_capture(rt, save_path, RejectionState::Direct);
    }
    result
}

fn reject_capture(rt: &mut StageRuntime, path: &Path, state: RejectionState) {
    let slot = path_key(path);
    // A failed replacement must never cancel an earlier trusted snapshot.
    if !rt
        .pending_saves
        .get(&save_key(path))
        .is_some_and(|rec| rec.generation.is_some() && path_key(&rec.save_path) == slot)
    {
        rt.rejected_captures.insert(
            slot,
            RejectedCapture {
                generation: rt.save_generation,
                state,
            },
        );
    }
}

// Keep the exact game-path receipt even after a readable completion. A
// replay through the observer cannot be recognized by the sidecar hash:
// that file still contains the previous successful save.
fn rejected_generation(rt: &StageRuntime, path: &Path, hash: Option<SaveHash>) -> Option<u64> {
    if rt.rejected_captures.is_empty() {
        return None;
    }
    let rejection = rt.rejected_captures.get(&path_key(path))?;
    match (&rejection.state, hash) {
        (RejectionState::Settled(previous), Some(current)) if *previous != current => None,
        _ => Some(rejection.generation),
    }
}

// Keep the shared destination receipt for disk recovery. The exact slot
// needs its own baseline because a failed write may have changed the bytes.
fn record_skipped_save(rt: &mut StageRuntime, path: &Path, key: PathBuf, hash: Option<SaveHash>) {
    let slot = path_key(path);
    let state = if let Some(digest) = hash {
        rt.finished_saves.insert(key, hash);
        RejectionState::Settled(digest)
    } else {
        rt.finished_saves.entry(key).or_insert(None);
        if rt
            .rejected_captures
            .get(&slot)
            .is_some_and(|r| matches!(r.state, RejectionState::Direct))
        {
            return;
        }
        RejectionState::Observer(None)
    };
    let generation = rejected_generation(rt, path, hash).unwrap_or(rt.save_generation);
    rt.rejected_captures
        .insert(slot, RejectedCapture { generation, state });
}

fn game_saving_locked(rt: &mut StageRuntime, save_path: &Path) -> Result<PathBuf, String> {
    let replaces = if save_path.is_file() {
        hash_file_on_worker(save_path.to_path_buf())
    } else {
        None
    };
    game_saving_locked_with_replaces(rt, save_path, replaces)
}

fn game_saving_locked_with_replaces(
    rt: &mut StageRuntime,
    save_path: &Path,
    replaces: Option<SaveHash>,
) -> Result<PathBuf, String> {
    if rt.live.is_none() {
        return Err("Stage 1 did not complete".into());
    }
    if rt.awaiting_save_path {
        return Err(paused_save_error(rt));
    }
    if rt.inventory_untrusted {
        return Err("Co-save writes paused until inventory is successfully reloaded.".into());
    }
    let sidecar = cosave_path_for_save(save_path);
    let pending_path = pending_cosave_path_for_save(save_path);
    let game_build = parse_hex_sha256(rt.identity.info.exe_sha256.as_deref());
    let now_ms = unix_now_ms();
    let key = save_key(save_path);
    if other_slot_pending(rt, save_path) {
        return Err("A different save sharing this sidecar is still pending.".into());
    }
    if let Some(record) = rt.pending_saves.get(&key) {
        if rt.recovery_boundary.is_some() && !record.files_match() {
            return Err(
                "The pending co-save or its destination changed. Left both files untouched.".into(),
            );
        }
    } else {
        check_recovery_pending(rt, &pending_path)?;
    }
    // A failed retirement can leave a valid, untracked snapshot on disk.
    // Only a second capture of our own unchanged live transaction can replace it.
    match fs::symlink_metadata(&pending_path) {
        Ok(meta)
            if meta.is_file()
                && rt.pending_saves.get(&key).is_some_and(|rec| {
                    rec.is_live(rt)
                        && rec.files_match()
                        && CoSaveStore::load_from_file(&pending_path).is_ok()
                }) => {}
        Ok(_) if pending_backup_blocked(&pending_path) => return Err(PENDING_COLLISION.into()),
        Ok(_) => return Err("Unresolved pending co-save. Left both files untouched.".into()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.to_string()),
    }
    // Do this before a discoverable snapshot or an inventory strip exists.
    protect_recovery_sidecar(rt, save_path, &sidecar)?;
    preserve_before_write(rt, &sidecar)?;
    let live = rt.live.as_ref().ok_or("Stage 1 did not complete")?;
    let already_stripped = rt
        .pending_saves
        .values()
        .any(|r| r.is_live(rt) && !r.stripped_mod_items.is_empty());
    let previous_sidecar = CoSaveStore::read_header_from_file(&sidecar).ok();
    // Never hold the store lock across a bridge call. Overlapping captures share
    // the first strip until the last outstanding write completes.
    let capture = if let Some(persistence) = rt.persistence().filter(|_| !already_stripped) {
        match persistence.strip_mod_content() {
            Ok(items) => Some(items),
            Err(error) => return Err(rt.inventory_error(error)),
        }
    } else {
        None
    };
    let snapshot = {
        let mut store = live.cosave.lock().unwrap_or_else(|e| e.into_inner());
        // Even a late bridge must strip and return its live items around the
        // engine write. Do not replace or add rows until a load has restored it.
        if let Some(items) = capture.as_ref().filter(|_| !rt.defer_inventory_capture) {
            let active = rt.active_save_mods().map(|m| m.mod_id.clone()).collect();
            fablex_bridge_api::content::merge_isolated_items(
                &mut store,
                &active,
                &rt.unrestored_items,
                items,
            );
        }
        store.ensure_lineage();
        let mut snap = store.clone();
        let next_cp = snap
            .checkpoint()
            .saturating_add(1)
            .max(snap.save_counter().saturating_add(1));
        snap.set_checkpoint(next_cp);
        snap.set_written_unix_ms(now_ms);
        snap.set_replaces(replaces);
        snap.set_game_build(game_build);
        snap.set_pending(true);
        snap
    };
    let stripped_mod_items = capture.unwrap_or_default();
    let pending_header = match snapshot
        .save_to_file(&pending_path)
        .and_then(|()| CoSaveStore::read_header_from_file(&pending_path))
    {
        Ok(header) => header,
        Err(e) => {
            rt.return_stripped_items(&stripped_mod_items);
            return Err(e.to_string());
        }
    };
    // A second capture of the same slot supersedes the first only after
    // successfully writing the replacement snapshot.
    let stripped_mod_items = rt
        .pending_saves
        .remove(&key)
        .filter(|r| r.is_live(rt) && !r.stripped_mod_items.is_empty())
        .map_or(stripped_mod_items, |r| r.stripped_mod_items);
    rt.finished_saves.remove(&key);
    rt.rejected_captures.remove(&path_key(save_path));
    rt.pending_saves.insert(
        key,
        PendingSaveRecord {
            generation: Some(rt.save_generation),
            retired_stat: None,
            pending_header,
            previous_sidecar,
            save_path: save_path.to_path_buf(),
            pending_path: pending_path.clone(),
            sidecar_path: sidecar,
            replaces,
            last_stat: None,
            stripped_mod_items,
        },
    );
    Ok(pending_path)
}

/// The game wrote `save_path`: step 2 of the two-step save protocol.
///
/// If a before-save `.fablex.pending` snapshot exists and the save file on disk did not change
/// (cancelled or failed save), discards `.pending` and preserves the previous pair. Otherwise
/// runs Lua `on_save` / `HookPoint::SaveWrite` / `fablex.game.saving`, hashes `save_path` on a
/// worker thread, and atomically writes the bound v3 `<save>.fablex` sidecar.
///
/// Called by the game's save hook once the address library locates it, and by
/// `fablex_notify_game_saved`.
/// Returns an error without writing a co-save during no-mods recovery.
pub fn notify_game_saved(save_path: &Path) -> Result<PathBuf, String> {
    let mut slot = lock_runtime();
    let Some(rt) = slot.as_mut() else {
        return Err("runtime not booted".to_owned());
    };
    if rt.live.is_none() {
        boot_stage1_locked(rt, "game-saved");
    }
    if rt.in_recovery() {
        return Err(RECOVERY_SKIP.into());
    }
    if crate::lifecycle::has_queued_load() {
        apply_lifecycle_events_locked(rt);
    } else {
        capture_level0_writes(rt, false);
    }
    game_saved_locked(rt, save_path)
}

fn game_saved_locked(rt: &mut StageRuntime, save_path: &Path) -> Result<PathBuf, String> {
    if rt.live.is_none() {
        return Err("Stage 1 did not complete".into());
    }
    let sidecar = cosave_path_for_save(save_path);
    let pending_path = pending_cosave_path_for_save(save_path);
    let key = save_key(save_path);
    if other_slot_pending(rt, save_path) {
        return Err("Completion belongs to a different save sharing this sidecar.".into());
    }
    let pending_record = match rt.pending_saves.remove(&key) {
        Some(rec) if !rec.is_live(rt) => {
            finish_pending_snapshot(rt, rec)?;
            return Ok(sidecar);
        }
        Some(mut rec) => {
            rec.restore_items(rt);
            Some(rec)
        }
        None => None,
    };

    // Hash the game's save file on a worker thread before deciding whether to bind, discard,
    // or wait (Rule 4 / `pairing::finalize`).
    let now_hash = if save_path.is_file() {
        hash_file_on_worker(save_path.to_path_buf())
    } else {
        None
    };
    let rejected = if pending_record.is_none() {
        rejected_generation(rt, save_path, now_hash)
    } else {
        None
    };
    if rt.awaiting_save_path {
        record_skipped_save(rt, save_path, key, now_hash);
        return Err(paused_save_error(rt));
    }
    // Even a rejected completion belongs to this world. Remember its bytes
    // before checking duplicate receipts so it can never save a later world.
    // A successful capture remains valid if returning its items failed.
    if pending_record.is_none() && rt.inventory_untrusted {
        record_skipped_save(rt, save_path, key, now_hash);
        return Err("Co-save writes paused until inventory is successfully reloaded.".into());
    }
    if pending_record.is_none() {
        // Archiving a rejected file must not turn a retry into a live save
        // for a different world. A new capture or changed digest can proceed.
        if let Err(err) = check_recovery_pending(rt, &pending_path) {
            record_skipped_save(rt, save_path, key, now_hash);
            return Err(err);
        }
        // Only now are the rejected write's bytes known. A prior digest
        // alone could let the first delayed completion save the wrong world.
        // Untracked pending files still follow disk recovery below.
        if let Some(generation) = rejected.filter(|_| !pending_path.is_file()) {
            record_skipped_save(rt, save_path, key, now_hash);
            if generation == rt.save_generation {
                return Err(
                    "Co-save capture failed. Skipped completion without a snapshot.".into(),
                );
            }
            return Ok(sidecar);
        }
        match fs::symlink_metadata(&pending_path) {
            Ok(meta) if meta.is_file() => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            _ => {
                record_skipped_save(rt, save_path, key, now_hash);
                return Err(
                    "Cannot safely inspect pending co-save. Left both files untouched.".into(),
                );
            }
        }
        if let Some(hash) = rt.finished_saves.get(&key) {
            if *hash == now_hash || now_hash.is_none() {
                return Ok(sidecar);
            }
            if pending_path.is_file() {
                record_skipped_save(rt, save_path, key, now_hash);
                return Err(
                    "Unresolved pending co-save from a different write. Left both files untouched."
                        .into(),
                );
            }
        }
    }
    // An untracked pending file came from another session, never from this VM.
    if pending_record.is_none() && pending_path.is_file() {
        let record = PendingSaveRecord::from_disk(save_path).map_err(|e| {
            record_skipped_save(rt, save_path, key.clone(), now_hash);
            e.to_string()
        })?;
        // This snapshot may have appeared during the first hash. Only a
        // digest obtained after reading its header can authorize binding.
        finish_pending_snapshot(rt, record)?;
        return Ok(sidecar);
    }
    if pending_record.is_none() {
        if let Err(err) = protect_recovery_sidecar(rt, save_path, &sidecar) {
            record_skipped_save(rt, save_path, key, now_hash);
            return Err(err);
        }
    }
    let replaces = pending_record.as_ref().and_then(|r| r.replaces);
    let bound_hash = if let Some(rec) = pending_record {
        // The live path can remove the pending file on either discard or bind.
        // Refuse both before running callbacks if another writer changed either file.
        if !rec.files_match() {
            record_skipped_save(rt, save_path, key, now_hash);
            return Err(
                "Pending co-save or destination changed. Left both files untouched.".into(),
            );
        }
        match pairing::finalize(replaces, now_hash) {
            Finalize::Discard => {
                rt.finished_saves.insert(key, now_hash);
                let _ = fs::remove_file(&pending_path);
                rt.log(
                    &serde_json::json!({
                        "code": "FX-I030",
                        "level": "info",
                        "component": "fablex-cosave",
                        "message": "Save did not change; pending co-save discarded and previous pair kept",
                        "path": sidecar.to_string_lossy(),
                    })
                    .to_string(),
                );
                return Ok(sidecar);
            }
            Finalize::Wait => {
                rt.pending_saves.insert(key, rec);
                return Ok(sidecar);
            }
            Finalize::Bind(h) => Some(h),
        }
    } else {
        now_hash
    };

    if let Err(err) = preserve_before_write(rt, &sidecar) {
        record_skipped_save(rt, save_path, key, now_hash);
        return Err(err);
    }
    let live = rt.live.as_ref().ok_or("Stage 1 did not complete")?;
    live.native_plugins.bind_current_thread();
    let payload = serde_json::json!({ "save_path": save_path.to_string_lossy() });
    let mut save_ctx = HookContext::new(HookPoint::SaveWrite);
    save_ctx.data.insert(
        "save_path".to_owned(),
        fablex_bridge_api::HookValue::String(save_path.to_string_lossy().into_owned()),
    );
    live.script_host
        .dispatch_hook(&HookPoint::SaveWrite, &mut save_ctx);
    rt.bridge.dispatch_hook(HookPoint::SaveWrite, &mut save_ctx);
    let _ = live.script_host.dispatch_lifecycle_global("on_save", None);
    let _ = live
        .script_host
        .event_bus()
        .emit(TOPIC_GAME_SAVING, &payload);

    // Save-time cleanup: drop per-actor data of actors known to be gone (only when the
    // bridge can list live actors) and park data of absent or schema-downgraded mods.
    let active_schemas: BTreeMap<String, u32> = rt
        .active_save_mods()
        .map(|m| {
            (
                m.mod_id.clone(),
                m.manifest.cosave.map_or(1, |c| c.schema.max(1)),
            )
        })
        .collect();
    let active = active_schemas.keys().cloned().collect();
    let live_actors: Option<BTreeSet<u64>> = rt
        .bridge
        .live_actor_ids()
        .map(|ids| ids.into_iter().map(|id| id.raw()).collect());
    let game_build = parse_hex_sha256(rt.identity.info.exe_sha256.as_deref());
    let now_ms = unix_now_ms();
    let (sweep, result) = {
        let mut store = live.cosave.lock().unwrap_or_else(|e| e.into_inner());
        let protected = rt.protected_save_mods(&active, &store);
        let sweep = store.prepare_for_save_with_protected_mods(
            &active,
            &protected,
            live_actors.as_ref(),
            SaveSweepPolicy {
                parked_bytes_max: rt.boot_cfg.cosave_parked_bytes_max,
                orphan_keep_saves: rt.boot_cfg.cosave_orphan_keep_saves_override,
            },
        );
        // Record declared `cosave.schema` version for every active mod holding data or a ledger row.
        let with_data = store.mods_with_data();
        let save_site = fablex_bridge_api::breadcrumbs::intern_site("cosave.save");
        let cur_frame = fablex_bridge_api::breadcrumbs::current_frame();
        for (mod_id, schema_ver) in &active_schemas {
            if with_data.contains(mod_id) || store.mod_schema_version(mod_id).is_some() {
                let _crumb = fablex_bridge_api::breadcrumbs::CrumbGuard::enter_global(
                    fablex_bridge_api::breadcrumbs::Boundary::CoSave,
                    fablex_bridge_api::breadcrumbs::Mark {
                        mod_ix: fablex_bridge_api::breadcrumbs::mod_index(mod_id),
                        site: save_site,
                        frame: cur_frame,
                        t_us: fablex_bridge_api::breadcrumbs::now_us(),
                        arg: u64::from(*schema_ver),
                    },
                );
                let _ = store.set_mod_schema_version(mod_id, *schema_ver);
            }
        }
        store.ensure_lineage();
        store.set_written_unix_ms(now_ms);
        store.set_replaces(replaces);
        store.set_game_build(game_build);
        store.set_pending(false);
        store.set_save_hash(bound_hash);
        // Engine numbers of the new items this save may hold, so another machine (or a
        // rebuilt ledger) maps them back to the same items on load.
        if let Some(ledger) = &rt.content_ledger {
            let mut rows = store.content_ids();
            rows.extend(
                ledger.rows_for(
                    rt.content
                        .iter()
                        .filter(|r| rt.content.is_created(&r.id))
                        .map(|r| r.id.as_str()),
                ),
            );
            store.set_content_ids(&rows);
        }
        let save_res = store.save_to_file(&sidecar);
        if save_res.is_ok() {
            store.clear_journal();
        }
        (sweep, save_res)
    };
    if result.is_ok() {
        let _ = fs::remove_file(&pending_path);
        live.script_host
            .set_cosave_pairing(if bound_hash.is_some() {
                PairingState::Paired
            } else {
                PairingState::Fresh
            });
    }
    let mut sweep_lines = Vec::new();
    if sweep.dropped_actor_entries > 0 {
        sweep_lines.push(serde_json::json!({
            "code": "FX-I032",
            "level": "info",
            "component": "fablex-cosave",
            "message": format!(
                "Dropped per-actor co-save data of {} actor(s) no longer in the world ({} entries)",
                sweep.dropped_actors, sweep.dropped_actor_entries
            ),
        }));
    }
    for (mod_id, entries) in &sweep.dropped_orphan_mods {
        sweep_lines.push(serde_json::json!({
            "code": "FX-I033",
            "level": "info",
            "component": "fablex-cosave",
            "mod_id": mod_id,
            "message": format!(
                "Dropped co-save data of uninstalled mod '{mod_id}' ({entries} entries) after {} saves without it",
                rt.boot_cfg.cosave_orphan_keep_saves
            ),
        }));
    }
    for (mod_id, evicted) in &sweep.evicted_parked_mods {
        sweep_lines.push(serde_json::json!({
            "code": "FX-W037",
            "level": "warn",
            "component": "fablex-cosave",
            "mod_id": mod_id,
            "entries": evicted.entries,
            "bytes": evicted.bytes,
            "parked_bytes_max": rt.boot_cfg.cosave_parked_bytes_max,
            "message": format!(
                "Evicted parked co-save data of uninstalled mod '{mod_id}' ({} entries, {} bytes) because parked data exceeded [cosave] parked_bytes_max ({} bytes)",
                evicted.entries, evicted.bytes, rt.boot_cfg.cosave_parked_bytes_max
            ),
        }));
    }
    for line in sweep_lines {
        rt.log(&line.to_string());
    }
    let line = match &result {
        Ok(()) => serde_json::json!({
            "code": "FX-I030",
            "level": "info",
            "component": "fablex-cosave",
            "message": "Co-save written",
            "path": sidecar.to_string_lossy(),
        }),
        Err(err) => serde_json::json!({
            "code": "FX-E403",
            "level": "error",
            "component": "fablex-cosave",
            "message": format!("Co-save write failed: {err}"),
            "path": sidecar.to_string_lossy(),
        }),
    };
    rt.log(&line.to_string());
    crate::runtime_log::flush_active();
    result.map_err(|e| e.to_string())?;
    rt.finished_saves.insert(key, now_hash);
    rt.rejected_captures.remove(&path_key(save_path));
    rt.current_save = Some(save_path.to_path_buf());
    Ok(sidecar)
}

/// A disk-only snapshot has no generation proof. Use the same pairing rules at
/// boot, after a late notification and on load. Never replace an unrelated or
/// newer destination, even when the game file falls within the adoption window.
fn decide_pairing(
    rt: &mut StageRuntime,
    save_path: &Path,
    save_hash: SaveHash,
    finalized: Option<CoSaveHeader>,
    pending_path: Option<&Path>,
    siblings: &[(PathBuf, CoSaveHeader)],
) -> Pairing {
    let modified = file_modified_unix_ms(save_path).ok();
    let pending = pending_path.and_then(|path| {
        modified?;
        let header = CoSaveStore::read_header_from_file(path).ok()?;
        if !header.is_pending() || header.version != fablex_sdk::COSAVE_FORMAT_VERSION {
            return None;
        }
        if let Some(old) = finalized {
            if old.save_hash.is_none()
                || old.save_hash != header.replaces
                || old.written_unix_ms > header.written_unix_ms
                || (old.lineage == header.lineage && old.checkpoint >= header.checkpoint)
            {
                return None;
            }
        }
        Some(header.to_meta())
    });
    let others: Vec<_> = siblings
        .iter()
        .map(|(_, header)| header.to_meta())
        .collect();
    let decide = |pending| {
        pairing::decide(&PairingInputs {
            save_hash,
            save_modified_unix_ms: modified.unwrap_or_default(),
            finalized: finalized.map(|header| header.to_meta()),
            pending,
            others: &others,
            clock_slack_ms: DEFAULT_CLOCK_SLACK_MS,
            max_save_delay_ms: DEFAULT_MAX_SAVE_DELAY_MS,
        })
    };
    let decision = decide(pending);
    if decision == Pairing::AdoptPending {
        // A crash loses the in-memory failed-read guard. A valid header alone
        // cannot authorize replacing a damaged or unreadable destination.
        if finalized.is_some() {
            let sidecar = cosave_path_for_save(save_path);
            if let Err(err) = CoSaveStore::load_from_file_with_header(&sidecar)
                .and_then(|loaded| verify_selected(&sidecar, finalized, loaded))
            {
                let extension = match err {
                    CoSaveError::Io { .. } => "fablex.unread",
                    _ => "fablex.corrupt",
                };
                rt.recovery_backups.insert(path_key(&sidecar), extension);
                rt.log(&serde_json::json!({
                    "code": "FX-E403", "level": "error", "component": "fablex-cosave",
                    "message": format!("Cannot validate destination. Pending co-save left unbound: {err}"),
                    "path": sidecar.to_string_lossy(),
                }).to_string());
                return decide(None);
            }
        }
        // Detect a damaged payload early so we can fall back to stale policy
        // before the checked binder revalidates its own read.
        if let Some(path) = pending_path {
            if let Err(err) = CoSaveStore::load_from_file(path) {
                warn!(code = "FX-E403", "Ignoring damaged pending co-save: {err}");
                return decide(None);
            }
        }
    }
    decision
}

/// Scans sibling `*.fablex` headers in `save_path`'s folder (excluding `own_sidecar`), sorted
/// stably by path, reading at most 160 bytes per file.
fn scan_sibling_cosave_headers(
    save_path: &Path,
    own_sidecar: &Path,
) -> Vec<(PathBuf, CoSaveHeader)> {
    let Some(dir) = save_path.parent() else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let own_name = sibling_key(own_sidecar);
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && sibling_key(p) != own_name
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case(fablex_sdk::COSAVE_EXTENSION))
        })
        .collect();
    paths.sort();
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        if let Ok(hdr) = CoSaveStore::read_header_from_file(&path) {
            out.push((path, hdr));
        }
    }
    out
}

fn bind_preserved(
    rt: &mut StageRuntime,
    record: &PendingSaveRecord,
    hash: SaveHash,
) -> Result<CoSaveHeader, String> {
    // Recheck after validating the pending payload, including an initially absent destination.
    if !record.files_match() {
        return Err("Pending co-save or destination changed before binding.".into());
    }
    let quarantining =
        rt.recovery_backups.get(&path_key(&record.sidecar_path)) == Some(&"fablex.corrupt");
    preserve_before_write(rt, &record.sidecar_path)?;
    pairing::bind_pending_file_checked(
        &record.pending_path,
        &record.sidecar_path,
        hash,
        &record.pending_header,
        if quarantining {
            None
        } else {
            record.previous_sidecar.as_ref()
        },
    )
    .map_err(|err| err.to_string())
}

fn verify_selected(
    path: &Path,
    expected: Option<CoSaveHeader>,
    (actual, store): (CoSaveHeader, CoSaveStore),
) -> Result<CoSaveStore, CoSaveError> {
    if expected.is_some_and(|header| header != actual) {
        return Err(CoSaveError::Io {
            path: path.to_owned(),
            source: std::io::Error::other("Selected co-save changed before its body was read"),
        });
    }
    Ok(store)
}

/// Loads `source_path` with retry, turning I/O or body-corruption failures into the standard
/// `FX-E403` fallback so a bad co-save never blocks loading a game save.
fn load_chosen_cosave(
    rt: &mut StageRuntime,
    source_path: &Path,
    expected: Option<CoSaveHeader>,
    intended_state: PairingState,
    success_line: serde_json::Value,
) -> (CoSaveStore, bool, PairingState, serde_json::Value) {
    match load_cosave_with_retry(source_path)
        .and_then(|loaded| verify_selected(source_path, expected, loaded))
    {
        Ok(store) => {
            rt.recovery_backups.remove(&path_key(source_path));
            (store, true, intended_state, success_line)
        }
        Err(CoSaveError::Io { source, .. }) => {
            rt.recovery_backups
                .insert(path_key(source_path), "fablex.unread");
            (
                CoSaveStore::new(),
                false,
                PairingState::Fresh,
                serde_json::json!({
                    "code": "FX-E403",
                    "level": "error",
                    "component": "fablex-cosave",
                    "message": format!("Co-save could not be read. Starting empty this session: {source}"),
                    "path": source_path.to_string_lossy(),
                }),
            )
        }
        Err(err) => corrupt_cosave(rt, source_path, err),
    }
}

fn corrupt_cosave(
    rt: &mut StageRuntime,
    path: &Path,
    err: CoSaveError,
) -> (CoSaveStore, bool, PairingState, serde_json::Value) {
    rt.recovery_backups.insert(path_key(path), "fablex.corrupt");
    let mut line = serde_json::json!({
        "code": "FX-E403", "level": "error", "component": "fablex-cosave",
        "path": path.to_string_lossy(),
    });
    match preserve_before_write(rt, path) {
        Ok(()) => {
            line["message"] =
                format!("Co-save corrupt, moved aside and starting empty: {err}").into();
            line["moved_to"] = path
                .with_extension("fablex.corrupt")
                .to_string_lossy()
                .into_owned()
                .into();
        }
        Err(reason) => {
            line["message"] = format!("Co-save corrupt, starting empty: {err}. {reason}").into()
        }
    }
    (CoSaveStore::new(), false, PairingState::Fresh, line)
}

/// The game loaded `save_path`: chooses the matching co-save using SHA-256 content pairing
/// (`pairing::decide`), replaces the in-memory co-save, then fires `HookPoint::SaveLoad`,
/// `fablex.game.loaded` (including `"pairing"`), and Lua `on_load`.
///
/// A corrupt sidecar is quarantined when possible and an empty store is used, so a
/// bad file never blocks loading the game. If the path does not identify a readable game save,
/// the previous world is retired and new co-save writes pause until a known load.
/// During no-mods recovery only the world transition is applied. No sidecar is read.
pub fn notify_game_loaded(save_path: &Path) -> Result<(), String> {
    let mut slot = lock_runtime();
    let Some(rt) = slot.as_mut() else {
        return Err("runtime not booted".to_owned());
    };
    if rt.live.is_none() {
        boot_stage1_locked(rt, "game-loaded");
    }
    // This direct load follows every event already in the queue.
    apply_lifecycle_batch(rt, true);
    if rt.in_recovery() {
        retire_outgoing_world(rt);
        return Ok(());
    }
    game_loaded_locked(rt, Some(save_path)).inspect_err(|e| {
        log_lifecycle_error(rt, crate::lifecycle::LifecycleKind::Loaded, e);
    })
}

fn detach_cosave(rt: &mut StageRuntime) {
    rt.awaiting_save_path = true;
    rt.current_save = None;
    if let Some(live) = &rt.live {
        // Replace the shared contents for both native and script readers. Keep
        // disabled mods suspended until a known load can revalidate their schemas.
        *live.cosave.lock().unwrap_or_else(|e| e.into_inner()) = live.empty_store.clone();
        live.script_host.set_cosave_pairing(PairingState::Fresh);
    }
}

fn paused_save_error(rt: &StageRuntime) -> String {
    let message =
        "Co-save writes paused after an unidentified load. Load a save with a readable path to resume.";
    rt.log(
        &serde_json::json!({
            "code": "FX-W060", "level": "warn", "component": "fablex-lifecycle",
            "message": message,
        })
        .to_string(),
    );
    message.to_owned()
}

fn begin_world_load(rt: &StageRuntime) {
    if let Some(live) = &rt.live {
        // Lease release callbacks still see the outgoing co-save. Retire any
        // world work they schedule before the incoming world's hooks run.
        live.native_plugins.bind_current_thread();
        live.script_host.reset_actor_state();
        live.script_host.begin_world_load();
    }
}

fn retire_outgoing_world(rt: &mut StageRuntime) {
    begin_world_load(rt);
    advance_save_generation(rt);
}

fn game_loaded_locked(rt: &mut StageRuntime, path: Option<&Path>) -> Result<(), String> {
    if rt.live.is_none() {
        return Err("Stage 1 did not complete".into());
    }
    retire_outgoing_world(rt);
    // Only an explicit slot can identify what was read. Even a paired
    // sidecar for the newest file may belong to a different world.
    let Some(save_path) = path.filter(|p| crate::lifecycle::is_game_save_name(p) && p.is_file())
    else {
        detach_cosave(rt);
        return Err("Load path unknown. Co-save writes paused until a load identifies the save file. Check path_arg on game.load_game.".into());
    };
    let Some(save_hash) = hash_file_on_worker(save_path.to_path_buf()) else {
        detach_cosave(rt);
        return Err("Unable to read the loaded save file. Co-save writes paused. Check file access and load the save again.".into());
    };
    let sidecar = cosave_path_for_save(save_path);
    let pending_path = pending_cosave_path_for_save(save_path);
    let key = save_key(save_path);
    let conflict = other_slot_pending(rt, save_path);
    let interrupted = if conflict {
        None
    } else if pending_path.is_file()
        && pending_backup_blocked(&pending_path)
        && rt
            .pending_saves
            .get(&key)
            .is_none_or(|record| record.generation.is_none())
    {
        rt.pending_saves.remove(&key);
        rt.log(
            &serde_json::json!({
                "code": "FX-E403", "level": "error", "component": "fablex-cosave",
                "message": PENDING_COLLISION, "path": pending_path.to_string_lossy(),
            })
            .to_string(),
        );
        None
    } else if let Some(record) = rt.pending_saves.remove(&key) {
        Some(record)
    } else if !rt.finished_saves.contains_key(&key) && pending_path.is_file() {
        PendingSaveRecord::from_disk(save_path).ok()
    } else {
        None
    };

    let had_pending = !conflict && (interrupted.is_some() || pending_path.is_file());
    let mut slot_header = None;
    let (store, had_cosave, pairing_state, line) = {
        let mut sidecar_io_err: Option<std::io::Error> = None;
        let mut sidecar_corrupt_err: Option<CoSaveError> = None;
        let finalized_header = match CoSaveStore::read_header_from_file(&sidecar) {
            Ok(hdr) => Some(hdr),
            Err(CoSaveError::Io { ref source, .. })
                if source.kind() == std::io::ErrorKind::NotFound =>
            {
                None
            }
            Err(CoSaveError::Io { source, .. }) => {
                sidecar_io_err = Some(source);
                None
            }
            Err(err) => {
                sidecar_corrupt_err = Some(err);
                None
            }
        };
        // Pairing can select a sibling even when this destination failed to read.
        if sidecar_io_err.is_some() {
            rt.recovery_backups
                .insert(path_key(&sidecar), "fablex.unread");
        } else if sidecar_corrupt_err.is_some() {
            rt.recovery_backups
                .insert(path_key(&sidecar), "fablex.corrupt");
        }
        let siblings = scan_sibling_cosave_headers(save_path, &sidecar);
        let eligible = interrupted.as_ref().is_some_and(|record| {
            if sidecar_io_err.is_some()
                || sidecar_corrupt_err.is_some()
                || (record.generation.is_none() && rt.pre_recovery(&record.pending_header))
                || !record.can_recover()
                || (record.generation.is_none() && !unambiguous_slot(save_path))
            {
                return false;
            }
            if pairing::finalize(record.replaces, Some(save_hash)) == Finalize::Discard {
                // A paired load can arrive before the completion notification.
                // Never leave its cancelled snapshot eligible for a later write.
                if let Err(err) = record.discard_unchanged() {
                    warn!(
                        code = "FX-W060",
                        "Could not retire unchanged pending co-save: {err}"
                    );
                }
                return false;
            }
            true
        });
        let decision = decide_pairing(
            rt,
            save_path,
            save_hash,
            finalized_header,
            eligible.then_some(pending_path.as_path()),
            &siblings,
        );

        if matches!(decision, Pairing::Paired | Pairing::Stale { .. }) {
            slot_header = finalized_header;
        }

        match decision {
            Pairing::Paired => load_chosen_cosave(
                rt,
                &sidecar,
                finalized_header,
                PairingState::Paired,
                serde_json::json!({
                    "code": "FX-I031",
                    "level": "info",
                    "component": "fablex-cosave",
                    "message": "Co-save loaded",
                    "pairing": "paired",
                    "path": sidecar.to_string_lossy(),
                }),
            ),
            Pairing::Repaired { index } => {
                let matched_path = &siblings[index].0;
                load_chosen_cosave(
                    rt,
                    matched_path,
                    Some(siblings[index].1),
                    PairingState::Repaired,
                    serde_json::json!({
                        "code": "FX-I034",
                        "level": "info",
                        "component": "fablex-cosave",
                        "message": format!(
                            "Co-save re-paired by save content from '{}'",
                            matched_path.display()
                        ),
                        "pairing": "repaired",
                        "path": matched_path.to_string_lossy(),
                        "slot_sidecar": sidecar.to_string_lossy(),
                    }),
                )
            }
            Pairing::AdoptPending => match interrupted
                .as_ref()
                .ok_or_else(|| "Missing pending selection".to_owned())
                .and_then(|record| {
                    protect_recovery_sidecar(rt, save_path, &sidecar)?;
                    bind_preserved(rt, record, save_hash)
                }) {
                Ok(bound) => load_chosen_cosave(
                    rt,
                    &sidecar,
                    Some(bound),
                    PairingState::Adopted,
                    serde_json::json!({
                        "code": "FX-I035",
                        "level": "info",
                        "component": "fablex-cosave",
                        "message": "Adopted and bound pending co-save from interrupted save",
                        "pairing": "adopted",
                        "path": sidecar.to_string_lossy(),
                    }),
                ),
                Err(err) => (
                    CoSaveStore::new(),
                    false,
                    PairingState::Fresh,
                    serde_json::json!({
                        "code": "FX-E403",
                        "level": "error",
                        "component": "fablex-cosave",
                        "message": format!("Failed to adopt pending co-save; starting empty: {err}"),
                        "path": pending_path.to_string_lossy(),
                    }),
                ),
            },
            Pairing::Stale { checkpoint } => match rt.boot_cfg.cosave_on_unpaired {
                UnpairedPolicy::Warn => load_chosen_cosave(
                    rt,
                    &sidecar,
                    finalized_header,
                    PairingState::Stale,
                    serde_json::json!({
                        "code": "FX-W036",
                        "level": "warn",
                        "component": "fablex-cosave",
                        "message": "Co-save hash does not match this save's bytes; loaded stale co-save",
                        "pairing": "stale",
                        "action": "warn",
                        "checkpoint": checkpoint,
                        "path": sidecar.to_string_lossy(),
                    }),
                ),
                UnpairedPolicy::StartEmpty => (
                    CoSaveStore::new(),
                    false,
                    PairingState::Fresh,
                    serde_json::json!({
                        "code": "FX-W036",
                        "level": "warn",
                        "component": "fablex-cosave",
                        "message": "Co-save hash does not match this save's bytes; starting empty per [cosave] on_unpaired = \"start_empty\"",
                        "pairing": "fresh",
                        "action": "start_empty",
                        "checkpoint": checkpoint,
                        "path": sidecar.to_string_lossy(),
                    }),
                ),
            },
            Pairing::Fresh => {
                if let Some(source) = sidecar_io_err {
                    (
                        CoSaveStore::new(),
                        false,
                        PairingState::Fresh,
                        serde_json::json!({
                            "code": "FX-E403",
                            "level": "error",
                            "component": "fablex-cosave",
                            "message": format!("Co-save could not be read. Starting empty this session: {source}"),
                            "path": sidecar.to_string_lossy(),
                        }),
                    )
                } else if let Some(err) = sidecar_corrupt_err {
                    corrupt_cosave(rt, &sidecar, err)
                } else {
                    (
                        CoSaveStore::new(),
                        false,
                        PairingState::Fresh,
                        serde_json::json!({
                            "code": "FX-I031",
                            "level": "info",
                            "component": "fablex-cosave",
                            "message": "Save has no co-save; starting empty",
                            "pairing": "fresh",
                            "path": sidecar.to_string_lossy(),
                        }),
                    )
                }
            }
        }
    };

    if had_pending {
        if pairing_state == PairingState::Adopted && had_cosave {
            rt.finished_saves.insert(key, Some(save_hash));
        } else {
            record_skipped_save(rt, save_path, key, Some(save_hash));
        }
    }
    rt.log(&line.to_string());
    let mut store = store;
    if had_cosave {
        // A failed read, sibling repair or intentionally empty load never
        // authorizes replacement of this slot's original co-save.
        if rt.recovery_boundary.is_some() {
            rt.recovery_source = slot_header.map(|header| (path_key(save_path), header));
        }
        let load_site = fablex_bridge_api::breadcrumbs::intern_site("cosave.load");
        let cur_frame = fablex_bridge_api::breadcrumbs::current_frame();
        for mod_id in store.mods_with_data() {
            let _crumb = fablex_bridge_api::breadcrumbs::CrumbGuard::enter_global(
                fablex_bridge_api::breadcrumbs::Boundary::CoSave,
                fablex_bridge_api::breadcrumbs::Mark {
                    mod_ix: fablex_bridge_api::breadcrumbs::mod_index(&mod_id),
                    site: load_site,
                    frame: cur_frame,
                    t_us: fablex_bridge_api::breadcrumbs::now_us(),
                    arg: 0,
                },
            );
        }
    }
    // Rule 10 (F-25): if a loaded save carries data from a higher `cosave.schema` version
    // than the installed mod, disable that mod for this save and keep its data parked.
    let installed_schemas: BTreeMap<String, u32> = rt
        .resolved_mods
        .iter()
        .filter(|m| !rt.disabled_mods.contains(&m.mod_id))
        .map(|m| {
            (
                m.mod_id.clone(),
                m.manifest.cosave.map_or(1, |c| c.schema.max(1)),
            )
        })
        .collect();
    let downgrades = store.check_schema_downgrades(&installed_schemas);
    let mut save_disabled = BTreeSet::new();
    for dg in &downgrades {
        save_disabled.insert(dg.mod_id.clone());
        rt.log(
            &serde_json::json!({
                "code": "FX-E409",
                "level": "error",
                "component": "fablex-cosave",
                "mod_id": dg.mod_id,
                "saved_schema": dg.saved_schema,
                "installed_schema": dg.installed_schema,
                "message": format!(
                    "Save contains co-save schema v{} for mod '{}', which is newer than installed schema v{}; disabled for this save and kept its data parked",
                    dg.saved_schema, dg.mod_id, dg.installed_schema
                ),
            })
            .to_string(),
        );
    }
    rt.cosave_disabled_mods = save_disabled.clone();
    for line in reconcile_content_ids(rt, &store.content_ids()) {
        rt.log(&line);
    }
    rt.current_save = Some(save_path.to_path_buf());
    let live = rt.live.as_ref().ok_or("Stage 1 did not complete")?;
    rt.boot_cfg.apply_cosave_limits(&mut store);
    store.set_journal_enabled(true);
    store.clear_journal();
    *live.cosave.lock().unwrap_or_else(|e| e.into_inner()) = store;
    rt.awaiting_save_path = false;
    live.script_host.set_cosave_pairing(pairing_state);
    live.script_host.set_save_disabled_mods(save_disabled);
    // Mods whose declarative co-save migration failed are now save-disabled too: keep their
    // data parked and never stamp their new schema version over unmigrated data on save.
    let migration_disabled = live.script_host.save_disabled_mods();
    rt.cosave_disabled_mods.extend(migration_disabled);
    // Migrations can suspend additional owners. Only restore eligible items,
    // before load callbacks run and without holding the store lock across bridge calls.
    rt.unrestored_items.clear();
    rt.inventory_untrusted = false;
    if let Some(persistence) = rt.persistence() {
        let mut rows = live
            .cosave
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .isolated_mod_items();
        rows.retain(|id, _| {
            id.split_once(':').is_some_and(|(owner, _)| {
                installed_schemas.contains_key(owner) && !rt.cosave_disabled_mods.contains(owner)
            })
        });
        match fablex_bridge_api::content::restore_isolated_rows(persistence, rows) {
            Ok(parked) => rt
                .unrestored_items
                .extend(parked.into_iter().map(|item| item.id)),
            Err(error) => return Err(rt.inventory_error(error)),
        }
        rt.defer_inventory_capture = false;
    } else {
        rt.defer_inventory_capture = true;
    }
    let payload = serde_json::json!({
        "save_path": save_path.to_string_lossy(),
        "had_cosave": had_cosave,
        "pairing": pairing_state.as_str(),
    });
    let mut load_ctx = HookContext::new(HookPoint::SaveLoad);
    load_ctx.data.insert(
        "save_path".to_owned(),
        fablex_bridge_api::HookValue::String(save_path.to_string_lossy().into_owned()),
    );
    load_ctx.data.insert(
        "had_cosave".to_owned(),
        fablex_bridge_api::HookValue::Bool(had_cosave),
    );
    load_ctx.data.insert(
        "pairing".to_owned(),
        fablex_bridge_api::HookValue::String(pairing_state.as_str().to_owned()),
    );
    live.script_host
        .dispatch_hook(&HookPoint::SaveLoad, &mut load_ctx);
    rt.bridge.dispatch_hook(HookPoint::SaveLoad, &mut load_ctx);
    let _ = live
        .script_host
        .event_bus()
        .emit(TOPIC_GAME_LOADED, &payload);
    let _ = live.script_host.dispatch_lifecycle_global("on_load", None);
    drain_script_logs_and_diagnostics_locked(rt);
    crate::runtime_log::flush_active();
    Ok(())
}

// Return the exact paths protected by new receipts. An explicitly ordered
// save after the last resolved load in this batch can supersede its own receipt.
fn capture_level0_writes(rt: &mut StageRuntime, ambiguous: bool) -> BTreeSet<PathBuf> {
    let mut skipped = BTreeSet::new();
    // Level 0 save-folder trigger (F-27): drain write opens classified by the zero-alloc
    // `CreateFileW` / `RedirectPolicy` observer under `[lifecycle] save_dir` and kick off a
    // pending snapshot even when no `game.save_game` function hook is installed.
    for (kind, path) in fablex_bridge_api::level0_save_observer().drain_events() {
        if kind != fablex_bridge_api::SaveFileEventKind::Write {
            continue;
        }
        // Hash only previously rejected slots, once per observation.
        let observed_hash = if let Some(rejected) = rt.rejected_captures.get_mut(&path_key(&path)) {
            let Some(hash) = rejected.state.distinct_observation(&path, ambiguous) else {
                continue;
            };
            Some(hash)
        } else {
            None
        };
        if !ambiguous && rt.awaiting_save_path {
            reject_capture(
                rt,
                &path,
                RejectionState::Observer(
                    observed_hash.or_else(|| hash_file_on_worker(path.clone())),
                ),
            );
            paused_save_error(rt);
            continue;
        }
        if ambiguous {
            let key = save_key(&path);
            if !rt
                .pending_saves
                .get(&key)
                .is_some_and(|rec| rec.generation.is_some())
            {
                let unresolved = fs::symlink_metadata(pending_cosave_path_for_save(&path)).is_ok();
                let hash = observed_hash.or_else(|| hash_file_on_worker(path.clone()));
                // An old sidecar receipt cannot identify an unreadable write.
                // Only a new receipt may yield to this batch's ordered Saved.
                let fresh = !rt
                    .finished_saves
                    .get(&key)
                    .is_some_and(|prior| hash.is_none() || *prior == hash);
                if fresh || hash.is_none() || unresolved {
                    record_skipped_save(rt, &path, key, hash);
                }
                if fresh && !unresolved {
                    skipped.insert(path_key(&path));
                }
            }
            rt.log(&serde_json::json!({
                "code": "FX-W060", "level": "warn", "component": "fablex-lifecycle",
                "message": "Skipped Level 0 co-save capture: a load occurred before the write could be attributed to a world.",
                "path": path.to_string_lossy(),
            }).to_string());
            continue;
        }
        if !rt
            .pending_saves
            .get(&save_key(&path))
            .is_some_and(|rec| rec.is_live(rt))
        {
            let existing_hash = CoSaveStore::read_header_from_file(&cosave_path_for_save(&path))
                .ok()
                .and_then(|h| h.save_hash);
            if let Err(err) = game_saving_locked_with_replaces(rt, &path, existing_hash) {
                reject_capture(
                    rt,
                    &path,
                    RejectionState::Observer(
                        observed_hash.or_else(|| hash_file_on_worker(path.clone())),
                    ),
                );
                let lifecycle_error = rt.inventory_untrusted || err == RECOVERY_PENDING;
                let message = if lifecycle_error || err == PENDING_COLLISION {
                    err
                } else {
                    format!("Level 0 co-save capture failed: {err} Check folder permissions and archive unresolved pending files and backups together before retrying.")
                };
                rt.log(
                    &serde_json::json!({
                        "code": if lifecycle_error { "FX-W060" } else { "FX-E403" },
                        "level": if lifecycle_error { "warn" } else { "error" },
                        "component": "fablex-cosave",
                        "path": path.to_string_lossy(), "message": message,
                    })
                    .to_string(),
                );
            }
        }
    }
    skipped
}

// The engine has already switched worlds, even though the queued load has
// not reached Lua yet. Never run live save callbacks or sweep outgoing actors.
fn finish_before_queued_load(rt: &mut StageRuntime, path: &Path) -> Result<(), String> {
    let key = save_key(path);
    if other_slot_pending(rt, path) {
        return Err("A different save sharing this sidecar is still pending.".into());
    }
    let Some(mut record) = rt.pending_saves.remove(&key) else {
        let hash = hash_file_on_worker(path.to_path_buf());
        record_skipped_save(rt, path, key, hash);
        return Err(
            "Save preceded a queued load without a captured snapshot. Co-save skipped.".into(),
        );
    };
    if record.is_live(rt) {
        record.retired_stat = file_stat_key(path);
    }
    finish_pending_snapshot(rt, record).map(|_| ())
}

/// Applies lifecycle events queued by the game hooks since the last frame
/// (`game.world_loaded`, `game.save_game`, `game.load_game`), in order.
fn apply_lifecycle_events_locked(rt: &mut StageRuntime) {
    apply_lifecycle_batch(rt, false);
}

fn apply_lifecycle_batch(rt: &mut StageRuntime, followed_by_load: bool) {
    use crate::lifecycle::{LifecycleKind, ID_WORLD_LOADED};

    let events = crate::lifecycle::drain_events();
    let last_load = if followed_by_load {
        Some(events.len())
    } else {
        events
            .iter()
            .rposition(|ev| ev.kind == LifecycleKind::Loaded)
    };
    if rt.in_recovery() {
        // Preserve world boundaries without touching the save folder, even on exit.
        let _ = crate::lifecycle::drain_failed_saves();
        for (index, ev) in events.into_iter().enumerate() {
            match ev.kind {
                LifecycleKind::Loaded => retire_outgoing_world(rt),
                LifecycleKind::WorldLoaded if last_load.is_none_or(|load| index > load) => {
                    fire_world_ready_locked(rt, &format!("hook:{ID_WORLD_LOADED}"))
                }
                LifecycleKind::WorldLoaded | LifecycleKind::Saved => {}
            }
        }
        return;
    }
    let mut skipped = capture_level0_writes(rt, last_load.is_some());
    if last_load.is_some() {
        // The engine already switched inventories. Even a failure or completion
        // drained before Loaded must not restore old items into it. Keep the
        // snapshots and advance each generation only at its own load event.
        for rec in rt.pending_saves.values_mut() {
            rec.stripped_mod_items.clear();
        }
    }
    for failed in crate::lifecycle::drain_failed_saves() {
        if let Some(path) = &failed.path {
            let key = save_key(path);
            // A path alone cannot cancel an earlier world's snapshot.
            let live = rt
                .pending_saves
                .get(&key)
                .is_some_and(|rec| rec.is_live(rt) && path_key(&rec.save_path) == path_key(path));
            if let Some(mut rec) = live.then(|| rt.pending_saves.remove(&key)).flatten() {
                rec.restore_items(rt);
                if rec.files_match() {
                    let _ = fs::remove_file(&rec.pending_path);
                }
                record_skipped_save(rt, path, key, hash_file_on_worker(path.clone()));
            }
        }
        rt.log(
            &serde_json::json!({
                "level": "warn",
                "component": "fablex-lifecycle",
                "id": crate::lifecycle::ID_SAVE_GAME,
                "return_value": failed.raw_return,
                "path": failed.path.as_ref().map(|p| p.to_string_lossy().into_owned()),
                "message": "Game save function reported failure; skipping on_save and co-save write",
            })
            .to_string(),
        );
    }

    for (index, ev) in events.into_iter().enumerate() {
        let before_load = last_load.is_some_and(|load| index < load);
        let result = match ev.kind {
            LifecycleKind::WorldLoaded => {
                if !before_load {
                    fire_world_ready_locked(rt, &format!("hook:{ID_WORLD_LOADED}"));
                }
                continue;
            }
            LifecycleKind::Loaded if before_load => {
                // Retire every generation in order so intervening save completions
                // still use their captured snapshots. The engine is already in
                // the final world, so never restore or run hooks for this slot.
                retire_outgoing_world(rt);
                detach_cosave(rt);
                continue;
            }
            LifecycleKind::Loaded => game_loaded_locked(rt, ev.path.as_deref()),
            LifecycleKind::Saved => {
                let path = ev
                    .path
                    .filter(|path| !path.as_os_str().is_empty())
                    .or_else(|| {
                        rt.boot_cfg.lifecycle_save_dir.as_deref().and_then(|d| {
                            crate::lifecycle::newest_save_in(Path::new(
                                &crate::lifecycle::expand_env(d),
                            ))
                        })
                    });
                match path {
                    None => Err("Save path unknown. Co-save skipped. Set path_arg on the ID or lifecycle.save_dir in fablex.toml.".into()),
                    Some(path) if before_load => {
                        skipped.remove(&path_key(&path));
                        finish_before_queued_load(rt, &path)
                    }
                    Some(path) => {
                        if !rt.awaiting_save_path && skipped.remove(&path_key(&path)) {
                            // Only this batch's fresh ambiguous observation can
                            // yield to an explicitly ordered post-load save.
                            rt.finished_saves.remove(&save_key(&path));
                            rt.rejected_captures.remove(&path_key(&path));
                        }
                        game_saved_locked(rt, &path).map(|_| ())
                    }
                }
            }
        };
        if let Err(e) = result {
            log_lifecycle_error(rt, ev.kind, &e);
        }
    }
}

fn log_lifecycle_error(rt: &StageRuntime, kind: crate::lifecycle::LifecycleKind, error: &str) {
    rt.log(
        &serde_json::json!({
            "code": "FX-W060",
            "level": "warn",
            "component": "fablex-lifecycle",
            "message": format!("Lifecycle event failed: {error}"),
            "id": kind.id(),
        })
        .to_string(),
    );
}

#[cfg(test)]
thread_local! {
    pub(crate) static AFTER_PENDING_SYNC: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
    pub(crate) static FAIL_NEXT_BACKUP_LINK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(crate) static BEFORE_BODY_RETRY: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
    pub(crate) static FAILED_BODY_READS: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

/// Reads a co-save, retrying briefly on I/O errors (scanners and sync tools hold files open).
fn load_cosave_with_retry(sidecar: &Path) -> Result<(CoSaveHeader, CoSaveStore), CoSaveError> {
    let mut attempt = 0;
    loop {
        let read = || {
            #[cfg(test)]
            if FAILED_BODY_READS.get() > 0 {
                FAILED_BODY_READS.set(FAILED_BODY_READS.get() - 1);
                return Err(CoSaveError::Io {
                    path: sidecar.to_owned(),
                    source: std::io::ErrorKind::PermissionDenied.into(),
                });
            }
            CoSaveStore::load_from_file_with_header(sidecar)
        };
        match read() {
            Err(CoSaveError::Io { .. }) if attempt < 3 => {
                #[cfg(test)]
                if let Some(swap) = BEFORE_BODY_RETRY.take() {
                    swap(sidecar);
                }
                attempt += 1;
                std::thread::sleep(Duration::from_millis(50 * attempt));
            }
            other => return other,
        }
    }
}

#[test]
fn selected_cosave_disappearing_before_body_read_is_not_a_successful_load() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("selected.fablex");
    CoSaveStore::new().save_to_file(&path).unwrap();
    CoSaveStore::read_header_from_file(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert!(matches!(
        load_cosave_with_retry(&path),
        Err(CoSaveError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound
    ));
}

/// Number of runtime ticks since Stage 1 (Present-driven or manual).
#[must_use]
pub fn frames_ticked() -> u64 {
    lock_runtime().as_ref().map_or(0, |rt| rt.frames_ticked)
}

/// Shuts down the active runtime: `on_shutdown`, native plugins, Lua VMs, bridge hooks.
/// Returns all core notices recorded during the active session (`F-43`).
#[must_use]
pub fn notice_history() -> Vec<crate::notices::CoreNotice> {
    let slot = lock_runtime();
    slot.as_ref()
        .map_or_else(Vec::new, |rt| rt.notices.history())
}

/// Safe to call more than once.
pub fn shutdown_runtime() -> FablexStatus {
    crate::sledgehammer_boot::shutdown();
    shutdown_runtime_locked()
}

/// [`shutdown_runtime`] without the Sledgehammer staged boot: tears down fable-ext's own
/// runtime. The staged boot's `shutdown` callback lands here.
pub(crate) fn shutdown_runtime_locked() -> FablexStatus {
    let mut slot = lock_runtime();
    // Under the lock, so a Stage 1 already running cannot set Running after this.
    BOOT_GENERATION.fetch_add(1, Ordering::AcqRel);
    set_stage(BootStage::NotBooted);
    set_active_tick_source(TickSource::Present);
    crate::lifecycle::clear_game_update();
    fablex_bridge_api::level0_save_observer().set_save_dir(None);
    crate::selftest::stop();
    if let Some(mut rt) = slot.take() {
        crate::settings_menu::uninstall();
        if let Some(mut live) = rt.live.take() {
            let _ = live
                .script_host
                .dispatch_lifecycle_global("on_shutdown", None);
            let (diags, _) = live.script_host.diagnostics_since(live.script_diag_seq);
            for diag in diags {
                emit_log(
                    &rt.mods_dir,
                    rt.crashwatch.as_ref(),
                    &script_diagnostic_log_line(&diag),
                );
            }
            let (logs, _) = live.script_host.logs_since(live.script_log_cursor);
            for entry in logs {
                crate::runtime_log::enqueue_mod_log(
                    "lua",
                    &entry.mod_id,
                    entry.level,
                    &entry.message,
                );
            }
            live.native_plugins.unload_all();
        }
        // Unpatch every hook, Lua ones included, so the next boot in this process sees
        // the original prologues and the signatures still match.
        crate::addressing::deactivate();
        if let Some(tx) = rt.transaction_log.take() {
            let _ = tx.rollback("runtime shutdown cleanup", std::iter::empty::<String>());
        }
        crate::console_window::detach();
        crate::explorer_window::detach();
        rt.bridge.shutdown();
        // Notifications belong to this session even if there was no final tick.
        let _ = crate::lifecycle::drain_events();
        let _ = crate::lifecycle::drain_failed_saves();
    }
    drop(slot);
    crate::runtime_log::stop_active();
    FablexStatus::Ok
}

/// The active Lua [`ScriptHost`], once Stage 1 has run.
#[must_use]
pub fn active_script_host() -> Option<Arc<ScriptHost>> {
    let slot = lock_runtime();
    slot.as_ref()
        .filter(|rt| !rt.exited)
        .and_then(|rt| rt.live.as_ref())
        .map(|live| Arc::clone(&live.script_host))
}

/// Mods disabled for this session.
#[must_use]
pub fn disabled_mods() -> BTreeSet<String> {
    lock_runtime()
        .as_ref()
        .map(|rt| rt.disabled_mods.clone())
        .unwrap_or_default()
}

/// Triggers an immediate poll cycle and reload check on the active [`HotReloader`].
pub fn poll_hot_reloads_now() -> Vec<(String, bool)> {
    let mut slot = lock_runtime();
    let Some(live) = slot.as_mut().and_then(|rt| rt.live.as_mut()) else {
        return Vec::new();
    };
    let host = Arc::clone(&live.script_host);
    if let Some(ref mut reloader) = live.hot_reloader {
        reloader.process_reloads_now(&host)
    } else {
        Vec::new()
    }
}

fn catch_c_i32<F: FnOnce() -> i32>(f: F) -> i32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or(FablexStatus::ErrInternal.as_i32())
}

/// C ABI entry point called by `fablex-proxy` after the loader lock: runs Stage 0 only.
/// Stage 1 follows at the first DX12 Present (or the fallback timer, or `fablex_tick`).
#[no_mangle]
pub extern "C" fn fablex_bootstrap() -> i32 {
    catch_c_i32(|| match boot_stage0(None) {
        Ok(()) => FablexStatus::Ok.as_i32(),
        Err(err) => {
            error!("{err}");
            FablexStatus::ErrInternal.as_i32()
        }
    })
}

/// C ABI per-frame tick for hosts that drive frames themselves (`dt_seconds` frame delta).
/// Not needed in-game: the Present hook ticks the runtime.
#[no_mangle]
pub extern "C" fn fablex_tick(dt_seconds: f32) -> i32 {
    catch_c_i32(|| tick_runtime(dt_seconds).as_i32())
}

/// C ABI graceful shutdown export.
#[no_mangle]
pub extern "C" fn fablex_shutdown() -> i32 {
    catch_c_i32(|| shutdown_runtime().as_i32())
}

/// C ABI predicate returning `1` once Stage 0 has completed (hooks and VFS live), else `0`.
#[no_mangle]
pub extern "C" fn fablex_is_bootstrapped() -> i32 {
    std::panic::catch_unwind(|| i32::from(boot_stage() >= BootStage::Stage0)).unwrap_or(0)
}

/// C ABI boot stage: `0` not booted, `1` Stage 0 done, `2` Stage 1 done (mods running).
#[no_mangle]
pub extern "C" fn fablex_boot_stage() -> i32 {
    std::panic::catch_unwind(|| i32::from(BOOT_STAGE.load(Ordering::Acquire))).unwrap_or(0)
}

/// C ABI count of runtime ticks since Stage 1 (lets test hosts check the Present path).
#[no_mangle]
pub extern "C" fn fablex_frames_ticked() -> u64 {
    std::panic::catch_unwind(frames_ticked).unwrap_or(0)
}

/// C ABI "a game world finished loading" notification; fires `on_world_ready`.
#[no_mangle]
pub extern "C" fn fablex_notify_world_ready() -> i32 {
    catch_c_i32(|| notify_world_ready().as_i32())
}

unsafe fn path_from_utf8(ptr: *const u8, len: usize) -> Option<PathBuf> {
    if ptr.is_null() || len == 0 || len > isize::MAX as usize {
        return None;
    }
    // SAFETY: Caller supplies a readable slice of `len` bytes.
    let slice = unsafe { core::slice::from_raw_parts(ptr, len) };
    std::str::from_utf8(slice).ok().map(PathBuf::from)
}

/// C ABI "the game is about to write this save file" notification (UTF-8 path); writes the
/// pending co-save without running scripts.
///
/// # Safety
///
/// `save_path_utf8` must point to `len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn fablex_notify_game_saving(save_path_utf8: *const u8, len: usize) -> i32 {
    catch_c_i32(|| {
        let Some(path) = (unsafe { path_from_utf8(save_path_utf8, len) }) else {
            return FablexStatus::ErrInvalidArg.as_i32();
        };
        match notify_game_saving(&path) {
            Ok(_) => FablexStatus::Ok.as_i32(),
            Err(_) => FablexStatus::ErrInternal.as_i32(),
        }
    })
}

/// C ABI "the game wrote this save file" notification (UTF-8 path); writes the co-save.
///
/// # Safety
///
/// `save_path_utf8` must point to `len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn fablex_notify_game_saved(save_path_utf8: *const u8, len: usize) -> i32 {
    catch_c_i32(|| {
        let Some(path) = (unsafe { path_from_utf8(save_path_utf8, len) }) else {
            return FablexStatus::ErrInvalidArg.as_i32();
        };
        match notify_game_saved(&path) {
            Ok(_) => FablexStatus::Ok.as_i32(),
            Err(_) => FablexStatus::ErrInternal.as_i32(),
        }
    })
}

/// C ABI "the game loaded this save file" notification (UTF-8 path); loads the co-save.
/// A missing or malformed path still retires the outgoing world and pauses writes.
/// The caller receives `ErrInvalidArg` in that case.
///
/// # Safety
///
/// For a non-null pointer and nonzero, representable length, the caller must
/// supply a readable slice of `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn fablex_notify_game_loaded(save_path_utf8: *const u8, len: usize) -> i32 {
    catch_c_i32(|| {
        let Some(path) = (unsafe { path_from_utf8(save_path_utf8, len) }) else {
            // A bad argument loses the slot identity, not the load notification.
            // Use the Rust entry point so queued worlds retire in the same order.
            let _ = notify_game_loaded(Path::new(""));
            return FablexStatus::ErrInvalidArg.as_i32();
        };
        match notify_game_loaded(&path) {
            Ok(()) => FablexStatus::Ok.as_i32(),
            Err(_) => FablexStatus::ErrInternal.as_i32(),
        }
    })
}

/// C ABI helper allowing host test binaries to pass an explicit UTF-8 `mods_dir` (Stage 0).
///
/// # Safety
///
/// When `mods_dir_utf8` is non-null and `len > 0`, it must point to `len` valid UTF-8 bytes.
#[no_mangle]
pub unsafe extern "C" fn fablex_bootstrap_with_mods_dir(
    mods_dir_utf8: *const u8,
    len: usize,
) -> i32 {
    catch_c_i32(|| {
        let path_opt = if mods_dir_utf8.is_null() || len == 0 {
            None
        } else {
            // SAFETY: Caller supplies valid readable UTF-8 slice of length `len`.
            let slice = unsafe { core::slice::from_raw_parts(mods_dir_utf8, len) };
            std::str::from_utf8(slice).ok().map(PathBuf::from)
        };
        match boot_stage0(path_opt.as_deref()) {
            Ok(()) => FablexStatus::Ok.as_i32(),
            Err(err) => {
                error!("{err}");
                FablexStatus::ErrInternal.as_i32()
            }
        }
    })
}

fn update_crashwatch_snapshots(rt: &StageRuntime) {
    let Some(ref cw) = rt.crashwatch else {
        return;
    };
    // Compact JSON, cut item by item so the snapshot stays valid with thousands of mods.
    let load_order_items: Vec<serde_json::Value> = rt
        .load_order
        .iter()
        .map(|id| serde_json::Value::String(id.clone()))
        .collect();
    let load_order_json = crate::crash_protocol::fit_json_array(
        &load_order_items,
        crate::crash_protocol::SNAPSHOT_LIST_BYTES,
    );
    let mod_graph_items: Vec<serde_json::Value> = rt
        .resolved_mods
        .iter()
        .map(|m| {
            serde_json::json!({
                "mod_id": m.mod_id,
                "version": m.manifest.version,
                "dependencies": m.manifest.dependencies,
                "disabled": rt.disabled_mods.contains(&m.mod_id),
            })
        })
        .collect();
    let mod_graph_json = crate::crash_protocol::fit_json_array(
        &mod_graph_items,
        crate::crash_protocol::SNAPSHOT_LIST_BYTES,
    );
    let domains_json = serde_json::to_string(&domain_availability_map(&*rt.bridge))
        .unwrap_or_else(|_| "{}".to_string());
    let env_json = serde_json::json!({
        "game_build": rt.identity.info,
        "fablex_version": env!("CARGO_PKG_VERSION"),
        "fablex_commit": crate::boot_state::build_commit_hash(),
        "boot_stage": BOOT_STAGE.load(Ordering::Acquire),
        "abi_major": FABLEX_ABI_MAJOR,
        "abi_minor": FABLEX_ABI_MINOR,
        "mods_dir": rt.mods_dir.to_string_lossy(),
        "recon_enabled": rt.flags.recon_enabled,
        "overlay_enabled": rt.flags.overlay_enabled,
    })
    .to_string();
    cw.update_snapshots(&load_order_json, &mod_graph_json, &domains_json, &env_json);
}

/// `FX-I002` line for the probed game build, or `FX-W002` when no file version was found
/// (in which case `game_build_range` checks are skipped; any hash or Steam build id found is
/// still logged).
fn build_identity_log_line(identity: &BuildIdentity) -> String {
    let line = if gating_build_string(&identity.info).is_none() {
        serde_json::json!({
            "code": "FX-W002",
            "level": "warn",
            "component": "fablex-stage",
            "message": "No game file version found; game_build_range checks are skipped",
            "exe_path": identity.exe_path,
            "exe_sha256": identity.info.exe_sha256,
            "steam_app_id": identity.info.steam_app_id,
            "steam_build_id": identity.info.steam_build_id,
        })
    } else {
        serde_json::json!({
            "code": "FX-I002",
            "level": "info",
            "component": "fablex-stage",
            "message": "Game build identified",
            "exe_path": identity.exe_path,
            "exe_version": identity.info.exe_version,
            "exe_sha256": identity.info.exe_sha256,
            "steam_app_id": identity.info.steam_app_id,
            "steam_build_id": identity.info.steam_build_id,
            "appmanifest": identity.appmanifest,
            "hash_from_cache": identity.hash_from_cache,
        })
    };
    line.to_string()
}

/// Gives new content records engine numbers and creates them (`FX-E246` per refused record,
/// `FX-I247` when the game's item table is not mapped yet). The ledger is written back when
/// it gained rows; it is never rolled back, so a number once given out stays taken.
fn register_mod_content(
    mods_dir: &Path,
    cw: Option<&CrashWatch>,
    mut content: fablex_scene::ContentRegistry,
    bridge: &dyn fablex_bridge_api::EngineBridge,
) -> (
    fablex_scene::ContentRegistry,
    Option<fablex_scene::ContentIdLedger>,
) {
    let path = mods_dir.join("_runtime").join(fablex_scene::LEDGER_FILE);
    let mut ledger = match fablex_scene::ContentIdLedger::load(&path) {
        Ok(l) => l,
        Err(err) => {
            // Never overwrite a ledger we could not read: the numbers in it may be in saves.
            emit_log(
                mods_dir,
                cw,
                &serde_json::json!({
                    "code": "FX-E246",
                    "level": "error",
                    "component": "fablex-content",
                    "message": format!("New items were not created: the content ID ledger could not be read ({err}). Restore or remove the file to create them again."),
                    "path": path.to_string_lossy(),
                })
                .to_string(),
            );
            let empty = fablex_scene::ContentRegistry::default();
            return (empty, None);
        }
    };
    let outcome = fablex_scene::content::register_content(&mut content, bridge, &mut ledger);
    if !outcome.engine_available {
        if !content.is_empty() {
            emit_log(
                mods_dir,
                cw,
                &serde_json::json!({
                    "code": "FX-I247",
                    "level": "info",
                    "component": "fablex-content",
                    "message": format!("{} new item(s) declared by mods wait for this game build's item table to be mapped; fablex.content still lists them", content.len()),
                })
                .to_string(),
            );
        }
        return (content, Some(ledger));
    }
    if let Some(ref realloc) = outcome.reallocated_scheme {
        emit_log(
            mods_dir,
            cw,
            &serde_json::json!({
                "code": "FX-W248",
                "level": "warn",
                "component": "fablex-content",
                "kind": realloc.kind,
                "reallocated_count": realloc.reallocated_count,
                "message": format!(
                    "Content ID scheme for '{}' changed; reallocated {} ledger row(s) cleanly",
                    realloc.kind, realloc.reallocated_count
                ),
            })
            .to_string(),
        );
    }
    for failure in &outcome.failed {
        emit_log(
            mods_dir,
            cw,
            &serde_json::json!({
                "code": "FX-E246",
                "level": "error",
                "component": "fablex-content",
                "mod_id": failure.mod_id,
                "message": format!("New item '{}' was not created: {}", failure.id, failure.reason),
            })
            .to_string(),
        );
    }
    if !outcome.created.is_empty() {
        emit_log(
            mods_dir,
            cw,
            &serde_json::json!({
                "code": "FX-I030",
                "level": "info",
                "component": "fablex-content",
                "message": format!("Created {} new item(s) from mods", outcome.created.len()),
            })
            .to_string(),
        );
    }
    if ledger.is_dirty() {
        if let Err(err) = ledger.save(&path) {
            emit_log(
                mods_dir,
                cw,
                &serde_json::json!({
                    "code": "FX-W245",
                    "level": "warn",
                    "component": "fablex-content",
                    "message": format!("The content ID ledger could not be written ({err}); new items keep their numbers this session and saves still record them"),
                    "path": path.to_string_lossy(),
                })
                .to_string(),
            );
        }
    }
    (content, Some(ledger))
}

/// Compares a loaded save's content ID rows with the ledger (`FX-W245` per mismatch) and
/// imports rows the ledger lacks.
fn reconcile_content_ids(rt: &mut StageRuntime, saved: &BTreeMap<String, u32>) -> Vec<String> {
    let Some(ledger) = rt.content_ledger.as_mut() else {
        return Vec::new();
    };
    let mut lines: Vec<String> = ledger
        .reconcile(saved)
        .into_iter()
        .map(|m| {
            let msg = match (&m.ledger, &m.taken_by) {
                (Some(have), _) => format!(
                    "This save knows new item '{}' as number {:#x}, but this install uses {have:#x}; the item may be missing or wrong in this save",
                    m.id, m.saved
                ),
                (None, Some(other)) => format!(
                    "This save knows new item '{}' as number {:#x}, which this install already gives to '{other}'; one of them may be wrong in this save",
                    m.id, m.saved
                ),
                (None, None) => format!("Save content ID row for '{}' could not be used", m.id),
            };
            serde_json::json!({
                "code": "FX-W245",
                "level": "warn",
                "component": "fablex-content",
                "message": msg,
                "content_id": m.id,
            })
            .to_string()
        })
        .collect();
    if ledger.is_dirty() {
        let path = rt.mods_dir.join("_runtime").join(fablex_scene::LEDGER_FILE);
        if let Err(err) = ledger.save(&path) {
            lines.push(
                serde_json::json!({
                    "code": "FX-W245",
                    "level": "warn",
                    "component": "fablex-content",
                    "message": format!("The content ID ledger could not be written ({err})"),
                })
                .to_string(),
            );
        }
    }
    lines
}

/// Pluggable serializer converting a patched [`DataDocument`] into engine container bytes
/// keyed by target virtual-path extension (`.bxml` today; swap or add retail codecs at launch).
pub trait DataCodec: Send + Sync {
    /// Lowercase file extension without leading dot (for example `"bxml"`).
    fn extension(&self) -> &'static str;

    /// Encodes `doc` into raw container bytes for `vpath`.
    fn encode(&self, vpath: &VPath, doc: &DataDocument) -> Result<Vec<u8>, String>;
}

struct BxmlDataCodec;

impl DataCodec for BxmlDataCodec {
    fn extension(&self) -> &'static str {
        "bxml"
    }

    fn encode(&self, vpath: &VPath, doc: &DataDocument) -> Result<Vec<u8>, String> {
        fablex_bxml::data_to_bxml_document(doc)
            .and_then(|bxml| bxml.to_bytes())
            .map_err(|e| format!("serialize patched doc '{vpath}' as .bxml: {e}"))
    }
}

/// Extension-keyed registry of [`DataCodec`] implementations.
pub struct DataCodecRegistry {
    by_ext: BTreeMap<String, Box<dyn DataCodec>>,
}

impl std::fmt::Debug for DataCodecRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataCodecRegistry")
            .field("extensions", &self.by_ext.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl Default for DataCodecRegistry {
    fn default() -> Self {
        let mut reg = Self {
            by_ext: BTreeMap::new(),
        };
        reg.register(Box::new(BxmlDataCodec));
        reg
    }
}

impl DataCodecRegistry {
    /// Registers a codec under its lowercase extension.
    pub fn register(&mut self, codec: Box<dyn DataCodec>) {
        self.by_ext
            .insert(codec.extension().to_ascii_lowercase(), codec);
    }

    /// Encodes `doc` using the codec matching `vpath`'s extension (falling back to `.bxml`
    /// when no extension is present).
    pub fn encode(&self, vpath: &VPath, doc: &DataDocument) -> Result<Vec<u8>, String> {
        let ext = vpath
            .as_str()
            .rsplit(['/', '\\'])
            .next()
            .and_then(|leaf| leaf.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()))
            .unwrap_or_else(|| "bxml".to_owned());
        let codec = self.by_ext.get(&ext).ok_or_else(|| {
            format!("no DataCodec registered for patched target '{vpath}' (extension '.{ext}')")
        })?;
        codec.encode(vpath, doc)
    }
}

fn build_settings_mod_catalog(rt: &StageRuntime) -> Vec<crate::settings_menu::ModCatalogEntry> {
    let mut out = Vec::with_capacity(rt.resolved_mods.len() + rt.disabled_mods.len());
    let mut seen = BTreeSet::new();
    for m in &rt.resolved_mods {
        seen.insert(m.mod_id.clone());
        let boot_disabled = rt.disabled_mods.contains(&m.mod_id);
        let has_lua = m
            .manifest
            .tiers
            .as_ref()
            .is_some_and(|t| !t.scripts.is_empty())
            || m.mod_dir
                .as_deref()
                .and_then(fablex_script::default_entry_script)
                .is_some();
        out.push(crate::settings_menu::ModCatalogEntry {
            mod_id: m.mod_id.clone(),
            name: m.manifest.name.clone(),
            version: m.manifest.version.clone(),
            boot_disabled,
            boot_reason: rt.disabled_reasons.get(&m.mod_id).cloned(),
            boot_codes: rt
                .disabled_codes
                .get(&m.mod_id)
                .cloned()
                .unwrap_or_default(),
            has_lua,
        });
    }
    for mod_id in &rt.disabled_mods {
        if !seen.insert(mod_id.clone()) {
            continue;
        }
        let mod_dir = rt.mods_dir.join(mod_id);
        let parsed_mf = fs::read_to_string(mod_dir.join("manifest.json"))
            .ok()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
        let name = parsed_mf
            .as_ref()
            .and_then(|v| v.get("name"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or(mod_id.as_str())
            .to_owned();
        let version = parsed_mf
            .as_ref()
            .and_then(|v| v.get("version"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let has_lua = fablex_script::default_entry_script(&mod_dir).is_some();
        out.push(crate::settings_menu::ModCatalogEntry {
            mod_id: mod_id.clone(),
            name,
            version,
            boot_disabled: true,
            boot_reason: rt.disabled_reasons.get(mod_id).cloned(),
            boot_codes: rt.disabled_codes.get(mod_id).cloned().unwrap_or_default(),
            has_lua,
        });
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn materialize_cache_and_vfs(
    mods_dir: &Path,
    patched_docs: &BTreeMap<VPath, DataDocument>,
    vfs: &fablex_scene::VfsRegistry,
    load_order: &[String],
    build_identity: &str,
    bridge: &Arc<ForzaTechBridge>,
    tx: &mut TransactionLog,
    notices: Option<&crate::notices::NoticeQueue>,
    strict_format_check: bool,
) -> Result<(), String> {
    let cache_dir = mods_dir.join("_runtime").join("cache");
    fs::create_dir_all(&cache_dir).map_err(|e| format!("create cache dir: {e}"))?;

    let mut content_cache = crate::content_cache::ContentCache::open_for_boot(&cache_dir);
    // The scene has replaced only the winning authored source. Cache the exact encoded
    // bytes (including container metadata) before the normal breaker and validation pass.
    let mut active_layers: Vec<_> = vfs.active_overrides().into_iter().cloned().collect();
    let mut mounts = Vec::with_capacity(active_layers.len());
    for layer in &mut active_layers {
        let OverrideSource::InMemory {
            bytes,
            spill: fablex_bridge_api::SpillPolicy::Allowed,
        } = &layer.source
        else {
            continue;
        };
        if !patched_docs.contains_key(&layer.vpath) {
            continue;
        }
        let vpath = layer.vpath.as_str();
        let key = crate::content_cache::compute_cache_key(
            crate::content_cache::CachedKind::AuthoredDoc,
            vpath,
            &[(vpath.to_owned(), crate::content_cache::blake3_hex(bytes))],
            load_order,
            env!("CARGO_PKG_VERSION"),
            build_identity,
        );
        let (_, path, _) = content_cache.get_or_build(
            &key,
            vpath,
            crate::content_cache::CachedKind::AuthoredDoc,
            || Ok(bytes.to_vec()),
        )?;
        layer.source = OverrideSource::FilePath(path);
    }

    // Digest all VFS override sources through the metadata-backed memo (warm boot reads
    // file metadata only) and evaluate the F-72 asset breaker before mounting.
    let mut candidates = Vec::with_capacity(active_layers.len());
    let mut layer_digests: Vec<Option<String>> = Vec::with_capacity(active_layers.len());
    for layer in &active_layers {
        let digest = match &layer.source {
            OverrideSource::FilePath(p) => content_cache.memo_mut().digest_file(p).ok(),
            OverrideSource::InMemory { bytes, .. } => Some(crate::content_cache::blake3_hex(bytes)),
        };
        if let Some(ref d) = digest {
            candidates.push(crate::asset_breaker::AssetCandidate {
                mod_id: layer.mod_id.clone(),
                vpath: layer.vpath.as_str().to_owned(),
                digest: d.clone(),
            });
        }
        layer_digests.push(digest);
    }

    let mut strikes = crate::asset_breaker::AssetStrikes::load(mods_dir);
    let ingested = strikes.ingest_crash_reports(mods_dir, &candidates, notices);
    if !ingested.is_empty() || !strikes.files.is_empty() {
        let _ = strikes.save(mods_dir);
    }

    let mut mounted_vfs_layers = 0usize;
    for (layer, digest) in active_layers.iter().zip(layer_digests.iter()) {
        if let Some(d) = digest.as_deref() {
            if let Some(entry) = strikes.is_disabled(layer.vpath.as_str(), d) {
                warn!(
                    code = "FX-W431",
                    mod_id = %layer.mod_id,
                    vpath = %layer.vpath,
                    crashes = entry.consecutive_crashes,
                    "Skipping suspected asset disabled by crash strikes; falling back to game file"
                );
                continue;
            }
        }
        match crate::asset_breaker::validate_override_source_with_policy(
            layer.vpath.as_str(),
            &layer.source,
            strict_format_check,
        ) {
            Ok(forzatech_bridge::vfs::AssetValidation::Valid) => {}
            Ok(forzatech_bridge::vfs::AssetValidation::Warn(note)) => {
                warn!(
                    code = "FX-W431",
                    mod_id = %layer.mod_id,
                    vpath = %layer.vpath,
                    fault = "asset_unverified_format",
                    "{note}"
                );
            }
            Err(reason) => {
                warn!(
                    code = "FX-W431",
                    mod_id = %layer.mod_id,
                    vpath = %layer.vpath,
                    fault = "asset_refused",
                    "{reason}"
                );
                if let Some(q) = notices {
                    q.push(
                        "FX-W431",
                        Some(layer.mod_id.clone()),
                        crate::notices::NoticeSeverity::Warn,
                        format!(
                            "Refused mismatched asset '{}' from mod '{}': {reason}",
                            layer.vpath, layer.mod_id
                        ),
                        0,
                    );
                }
                continue;
            }
        }
        mounts.push((layer.vpath.clone(), layer.source.clone()));
        mounted_vfs_layers += 1;
    }

    let mount_count = mounts.len();
    let handles = bridge
        .mount_virtual_overrides(mounts)
        .map_err(|e| format!("mount {mount_count} overrides: {e}"))?;
    tx.record_bridge_overrides(
        bridge.clone(),
        handles,
        format!("{mount_count} boot overrides"),
    );

    if let Err(err) = content_cache.save() {
        warn!("failed saving content cache index/memo: {err}");
    }

    let manifest_cache = cache_dir.join("cache_index.json");
    let index_json = serde_json::json!({
        "patched_targets": patched_docs.keys().map(|v| v.as_str()).collect::<Vec<_>>(),
        "vfs_layers": mounted_vfs_layers,
        "boot_seq": content_cache.boot_seq(),
    })
    .to_string();
    fs::write(&manifest_cache, index_json)
        .map_err(|e| format!("write cache index {}: {e}", manifest_cache.display()))?;
    tx.record_cache_file(manifest_cache);
    Ok(())
}

fn unattributed_asset_error(diag: &fablex_scene::Diagnostic) -> bool {
    diag.code == ErrorCode::FxE203 && diag.mods.is_empty()
}

// Ambiguous codec failures leave the authored file in place. No mod is disabled,
// so the usual per-mod isolation messages cannot explain the missing edits.
fn log_asset_failures(
    diagnostics: &[fablex_scene::Diagnostic],
    phase: &str,
    mut log: impl FnMut(&str),
) {
    for diag in diagnostics.iter().filter(|d| unattributed_asset_error(d)) {
        log(&serde_json::json!({
            "code": diag.code.as_str(),
            "level": diag.severity.to_string(),
            "component": "fablex-scene",
            "phase": phase,
            "mods": diag.mods,
            "message": diag.what,
            "why": diag.why,
            "how_to_fix": diag.how_to_fix,
        })
        .to_string());
    }
}

/// Recomputes patches and VFS layers with `rt.disabled_mods` excluded and swaps the mounts:
/// the new plan is computed first, then the Stage 0 mounts are rolled back and the new ones
/// mounted, keeping the window without overrides as short as possible.
fn remount_without_disabled(rt: &mut StageRuntime, old_tx: TransactionLog) -> TransactionLog {
    let opts = SceneCheckOptions {
        excluded_mods: rt.disabled_mods.clone(),
        ..rt.check_opts.clone()
    };
    let isolated = check_with_isolation(&rt.mods_dir, &opts);
    log_asset_failures(&isolated.unattributed_errors, "remount", |line| {
        rt.log(line)
    });
    for extra in &isolated.disabled {
        if rt.disabled_mods.insert(extra.mod_id.clone()) {
            rt.disabled_codes
                .insert(extra.mod_id.clone(), extra.codes.clone());
            rt.disabled_reasons
                .insert(extra.mod_id.clone(), extra.reason.clone());
            rt.log(&mod_disabled_log_line(
                &extra.mod_id,
                &extra.codes,
                &extra.reason,
            ));
        }
    }
    let _ = old_tx.rollback(
        "remount without mods disabled in Stage 1",
        rt.disabled_mods.iter().cloned(),
    );
    let mut tx = TransactionLog::new();
    let build_key = rt
        .identity
        .info
        .exe_sha256
        .as_deref()
        .unwrap_or(rt.identity.info.exe_version.as_str());
    let line = match materialize_cache_and_vfs(
        &rt.mods_dir,
        &isolated.outcome.patched_documents,
        &isolated.outcome.vfs,
        &isolated.outcome.report.load_order,
        build_key,
        &rt.bridge,
        &mut tx,
        Some(&rt.notices),
        rt.boot_cfg.vfs_strict_format_check,
    ) {
        Ok(()) => serde_json::json!({
            "code": "FX-I005",
            "level": "info",
            "component": "fablex-stage",
            "message": "Data patches and VFS files remounted without disabled mods",
            "disabled": rt.disabled_mods,
        }),
        Err(err) => {
            let _ = std::mem::take(&mut tx).rollback(err.clone(), std::iter::empty::<String>());
            serde_json::json!({
                "code": "FX-E407",
                "level": "error",
                "component": "fablex-stage",
                "message": format!("Remount failed; running with no data patches or VFS files: {err}"),
            })
        }
    };
    rt.log(&line.to_string());
    rt.resolved_mods = isolated.outcome.resolved_mods;
    rt.load_order = isolated.outcome.report.load_order;
    tx
}

/// `FX-E407` line for one mod disabled for this session (its dependents get their own line).
fn mod_disabled_log_line(mod_id: &str, codes: &[String], reason: &str) -> String {
    serde_json::json!({
        "code": "FX-E407",
        "level": "warn",
        "component": "fablex-stage",
        "message": format!("Mod '{mod_id}' disabled for this session: {reason}"),
        "mod_id": mod_id,
        "disabled": true,
        "cause_codes": codes,
    })
    .to_string()
}

fn load_order_if_present(mods_dir: &Path) -> Option<LoadOrderFile> {
    let candidate = mods_dir.join("fablex_load_order.json");
    if candidate.is_file() {
        LoadOrderFile::from_file(&candidate).ok()
    } else {
        None
    }
}

/// The core's own capabilities plus whatever the engine bridge reports live.
fn live_capabilities(bridge: &dyn EngineBridge) -> BTreeSet<String> {
    let mut caps = fablex_bridge_api::CapabilitySet::core();
    caps.extend_from(&bridge.capabilities());
    caps.to_set()
}

fn domain_availability_map(bridge: &dyn EngineBridge) -> BTreeMap<DomainId, bool> {
    let mut map = BTreeMap::new();
    let rpg = bridge.query_rpg_domain();
    for dom in DomainId::ALL {
        let avail = rpg.is_some_and(|r| r.is_domain_available(dom));
        map.insert(dom, avail);
    }
    map
}

/// `[Character, Ui, Economy, NpcSocial, Combat, World]` availability for the native host.
fn domain_availability_array(bridge: &dyn EngineBridge) -> [bool; 6] {
    let map = domain_availability_map(bridge);
    [
        DomainId::Character,
        DomainId::Ui,
        DomainId::Economy,
        DomainId::NpcSocial,
        DomainId::Combat,
        DomainId::World,
    ]
    .map(|d| map.get(&d).copied().unwrap_or(false))
}

fn append_runtime_log(mods_dir: &Path, json_line: &str) {
    crate::runtime_log::enqueue_json(mods_dir, json_line);
    warn_if_needed(json_line);
}

fn warn_if_needed(json_line: &str) {
    if json_line.contains(FX_E310_CODE) {
        warn!("{json_line}");
    }
}
