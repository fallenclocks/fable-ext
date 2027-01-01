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
use fablex_scene::plugin_crashes::PLUGIN_CRASHES_CODE;
use fablex_scene::safety_config::SafetySwitches;
use fablex_scene::{ErrorCode, LoadOrderFile, ResolvedMod, SceneCheckOptions, TransactionLog};
use fablex_script::{ScriptHost, ScriptHostOptions};
use fablex_sdk::{
    file_modified_unix_ms, hash_file_sha256, pairing, unix_now_ms, CoSaveError, CoSaveFolder,
    CoSaveHeader, CoSaveStore, Finalize, Pairing, PairingInputs, PairingState, SaveHash,
    SaveSweepPolicy, DEFAULT_CLOCK_SLACK_MS, DEFAULT_MAX_SAVE_DELAY_MS,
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
use crate::timing::{ms, startup_step_line};
use crate::value_feeds::ValueFeeds;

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

/// Adds an in-memory plugin to the running game (tests without a DLL).
#[cfg(test)]
pub(crate) fn add_native_plugin_for_test(mod_id: &str, vtable: fablex_abi::FablexPluginVTable) {
    let mut slot = lock_runtime();
    let live = slot.as_mut().unwrap().live.as_mut().unwrap();
    live.native_plugins
        .register_in_memory_plugin_for_tests(mod_id, vtable);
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
    /// The author's tools talking to this game (`[dev] live_link`).
    live_link: Option<crate::live_link::LiveLink>,
    /// Background flight-recorder chunk writer (`_runtime/flight/chunk_*.jsonl`, `F-77`).
    flight_writer: Option<Arc<crate::flight_recorder::FlightChunkWriter>>,
    /// Recording bridge wrapping `StageRuntime::bridge` for flight-recorder chunks.
    recording_bridge: Option<Arc<fablex_bridge_api::RecordingBridge<ForzaTechBridge>>>,
    /// Monotonic sequence cursor into `script_host.diagnostics_since(...)` (`#268`).
    script_diag_seq: u64,
    /// Monotonic cursor into `script_host.logs_since(...)` (`#268`).
    script_log_cursor: u64,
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
    /// In-flight background SHA-256 hash result from the persistent co-save worker thread.
    pending_hash: Option<std::sync::mpsc::Receiver<Option<SaveHash>>>,
    /// Mod-range items stripped by `PersistenceBridge` before save, to restore after save.
    stripped_mod_items: Vec<fablex_bridge_api::PersistedModItem>,
}

/// Co-saves of one playthrough that stay when their game saves are gone.
const COSAVES_KEPT_WITHOUT_SAVE: usize = 20;
/// How many snapshots of interrupted saves each slot keeps.
const INTERRUPTED_SAVES_KEPT: usize = 5;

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
    /// The game functions that work out values for `fablex.pipeline`.
    value_feeds: ValueFeeds,
    /// Which lifecycle IDs are hooked on this build.
    lifecycle: crate::lifecycle::BindReport,
    /// Preflight options from Stage 0, reused to remount without mods disabled in Stage 1.
    check_opts: SceneCheckOptions,
    /// `FX-W217` and `FX-W218` messages already in the log.
    patch_warnings: BTreeSet<String>,
    /// Save file the current co-save belongs to (last save written or loaded).
    current_save: Option<PathBuf>,
    /// An unidentified load detached the shared store. Boot without a prior load is still writable.
    awaiting_save_path: bool,
    /// The player has been told that saves are paused, for the current pause.
    pause_noticed: AtomicBool,
    /// Notice ID of the newest save warning that the overlay has not drawn, or `0`.
    undrawn_save_warning: AtomicU64,
    /// The last load gave no path, so the files the game reads tell which save it is.
    save_found_by_reading: bool,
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
    /// A failed before-save can precede the write by an arbitrary interval. Keyed
    /// by game path.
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
    /// Stage 0 and Stage 1 startup phase timings shown in F10 Mod Profiler (`#291`).
    startup_phases: Vec<fablex_settings_menu::StartupPhaseTiming>,
    /// Per-mod boot conflict notes (VFS overrides, patch conflicts) shown in F10 Mod Status.
    boot_conflicts: BTreeMap<String, Vec<String>>,
    /// When Stage 0 began (`#291`).
    stage0_started_at: Instant,
    /// When Stage 0 finished, to time the wait for the first Present (`#291`).
    stage0_ended_at: Instant,
    /// Timestamp when Stage 1 began, used alongside `BOOT_HEALTHY_FRAMES` for boot-loop health.
    stage1_started_at: Option<Instant>,
    /// Deterministic quest graph state-machine engine populated from active mods' `quests/*.json`.
    quest_engine: Arc<fablex_scene::QuestGraphEngine>,
    /// Composed world spatial delta plans populated from active mods' `world/*.json`.
    spatial_deltas: Arc<fablex_scene::SpatialDeltaRegistry>,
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
        let already_paused = std::mem::replace(&mut self.inventory_untrusted, true);
        let message = format!(
            "Inventory isolation failed: {error}. Co-save writes paused until a successful reload."
        );
        if !already_paused {
            push_cosave_notice(
                self,
                "FX-W060",
                None,
                crate::notices::NoticeSeverity::Warn,
                "The data of your mods is not being saved, because the items they added could not be kept apart. Load a save to resume.",
            );
        }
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

    /// Where this installation keeps its co-saves.
    fn cosave_folder(&self) -> CoSaveFolder {
        CoSaveFolder::new(&self.mods_dir)
    }

    /// The game's save folder and the pattern its save files match: `[lifecycle] save_dir`
    /// when the player set one, else the ID table's `save_folder`.
    fn save_folder(&self) -> Option<(PathBuf, Option<String>)> {
        let from_table = crate::addressing::active()
            .and_then(|host| host.table().and_then(|table| table.save_folder.clone()));
        let configured = self.boot_cfg.lifecycle_save_dir.as_deref();
        let dir = configured.or_else(|| from_table.as_ref().map(|f| f.path.as_str()))?;
        Some((
            PathBuf::from(crate::lifecycle::expand_env(dir)),
            from_table.as_ref().and_then(|f| f.files.clone()),
        ))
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

    /// Records one start-up step for F10 and the log (`#291`).
    fn log_startup_step(&mut self, step: &str, took: Duration) {
        log_startup_step(
            &self.mods_dir,
            self.crashwatch.as_ref(),
            &mut self.startup_phases,
            step,
            took,
        );
    }

    /// Logs the start-up total once the first frame is done (`#291`).
    fn log_startup_total(&self) {
        let since_stage0 = self.stage0_started_at.elapsed();
        // Windows knows when the game started, a moment before it loaded the proxy.
        let line = match crate::timing::process_age() {
            Some(age) => {
                self.log(&startup_step_line(
                    STARTUP_BEFORE_FABLEX,
                    None,
                    age.saturating_sub(since_stage0),
                ));
                startup_step_line(STARTUP_TOTAL, None, age)
            }
            None => startup_step_line(STARTUP_TOTAL, None, since_stage0),
        };
        self.log(&line);
    }
}

/// Start-up step names that `fablex doctor` looks for.
const STARTUP_BEFORE_FABLEX: &str = "Before FableExt";
const STARTUP_TOTAL: &str = "Total to the first frame";

fn log_startup_step(
    mods_dir: &Path,
    cw: Option<&CrashWatch>,
    phases: &mut Vec<fablex_settings_menu::StartupPhaseTiming>,
    step: &str,
    took: Duration,
) {
    phases.push(fablex_settings_menu::StartupPhaseTiming {
        name: step.to_owned(),
        duration_ms: ms(took),
    });
    emit_log(mods_dir, cw, &startup_step_line(step, None, took));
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
    /// `ui.overlay_enabled` (default `true`). Safe mode and the last step of the boot-loop
    /// guard force it off.
    pub overlay_enabled: bool,
    /// Why [`Self::overlay_enabled`] is `false`: always on purpose, so it logs `FX-E310`.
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
    /// `ui.ui_scale`, `ui.font_size`, `ui.gamepad_menu_chord`, and `ui.persist_layout`.
    pub overlay_ui: forzatech_bridge::config::OverlayUiConfig,
    /// `ui.locale`: optional BCP-47 locale tag overlaid onto mod `config.ui.toml` (`#285`).
    pub ui_locale: Option<String>,
    /// `core.runtime`: which plumbing this session runs on (`FX-W004` when the setting
    /// could not be followed).
    pub core_runtime: crate::core_runtime::RuntimeSelection,
}

impl FablexUserFlags {
    /// Reads `<mods_dir>/_config/fablex.toml` merged with process env and CLI flags.
    #[must_use]
    pub fn load(mods_dir: &Path) -> Self {
        let safe_mode = detect_safe_mode_from_env_and_args();
        let mut overlay_enabled = true;
        let mut recon_enabled = std::env::var("FABLEX_RECON")
            .map(|v| v.trim() == "1" || v.trim().eq_ignore_ascii_case("true"))
            .unwrap_or(false);

        let mut game_build_override = None;
        let mut mark_key = None;
        let mut console_enabled = true;
        let mut console_hotkey = None;
        let mut overlay_fonts = forzatech_bridge::config::OverlayFontConfig::default();
        let mut overlay_ui = forzatech_bridge::config::OverlayUiConfig::default();
        let mut ui_locale = None;
        let mut explorer_enabled = true;
        let mut explorer_hotkey = None;
        let cfg_path = mods_dir.join("_config").join("fablex.toml");
        let parsed = fs::read_to_string(&cfg_path)
            .ok()
            .and_then(|raw| toml::from_str::<toml::Value>(&raw).ok());
        let core_runtime = crate::core_runtime::RuntimeSelection::from_config(parsed.as_ref());
        if let Some(val) = parsed {
            if let Some(value) = val.get("ui").and_then(|t| t.get("overlay_enabled")) {
                // `"false"` or `0` is a player who wants it off, although it is not valid.
                overlay_enabled = value.as_bool().unwrap_or(false);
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
            if let Some(scale_val) = ui.and_then(|t| t.get("ui_scale")) {
                let f = scale_val
                    .as_float()
                    .or_else(|| scale_val.as_integer().map(|i| i as f64));
                if let Some(f) = f {
                    overlay_ui.ui_scale_percent =
                        forzatech_bridge::config::OverlayUiConfig::scale_f32_to_percent(f as f32);
                }
            }
            if let Some(font_val) = ui.and_then(|t| t.get("font_size")) {
                let f = font_val
                    .as_float()
                    .or_else(|| font_val.as_integer().map(|i| i as f64));
                if let Some(f) = f {
                    overlay_ui.font_size_tenths =
                        forzatech_bridge::config::OverlayUiConfig::font_size_f32_to_tenths(
                            f as f32,
                        );
                }
            }
            if let Some(chord) = ui
                .and_then(|t| t.get("gamepad_menu_chord"))
                .and_then(toml::Value::as_str)
            {
                overlay_ui.gamepad_menu_chord = chord.trim().to_owned();
            }
            if let Some(flag) = ui
                .and_then(|t| t.get("persist_layout"))
                .and_then(toml::Value::as_bool)
            {
                overlay_ui.persist_layout = flag;
            }
            ui_locale = ui
                .and_then(|t| t.get("locale"))
                .and_then(toml::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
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
            overlay_safe_mode: safe_mode || !overlay_enabled,
            recon_enabled,
            console_enabled,
            console_hotkey,
            explorer_enabled,
            explorer_hotkey,
            game_build_override,
            mark_key,
            overlay_fonts,
            overlay_ui,
            ui_locale,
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
/// On the Sledgehammer runtime, the default, the stages run through Sledgehammer's staged
/// boot ([`crate::sledgehammer_boot`]); `[core] runtime = "fablex"` runs the code below
/// instead. Everything after the gate is the same code.
pub fn boot_stage0(explicit_mods_dir: Option<&Path>) -> Result<(), String> {
    let stage0_started = Instant::now();
    init_tracing();
    *STAGE0_STARTED.lock().unwrap_or_else(|e| e.into_inner()) = Some(stage0_started);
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

/// When [`boot_stage0`] was entered, so the Stage 0 time includes the gate and the build probe
/// that Sledgehammer's staged boot runs before [`stage0_armed`].
static STAGE0_STARTED: Mutex<Option<Instant>> = Mutex::new(None);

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
    let stage0_started = STAGE0_STARTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .unwrap_or_else(Instant::now);
    let mut startup_phases = Vec::new();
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

    // Boot safe mode (`[boot] safe_mode` or one-shot `_config/safe_mode_once`) and the
    // automatic boot-loop guard (`_runtime/boot_state.json`, `#277`).
    let once_safe_mode = crate::boot::consume_safe_mode_once(&mods_dir);
    let manual_safe_mode = once_safe_mode.unwrap_or(boot_cfg.safe_mode);
    let loop_decision = crate::boot_state::begin_boot_attempt(&mods_dir, manual_safe_mode);
    let effective_safe_mode = loop_decision.effective_safe_mode;
    let mut flags = FablexUserFlags::load(&mods_dir);
    if loop_decision.boot_loop_guarded && effective_safe_mode == BootSafeMode::NoMods {
        // Without native plugins the game did not start either, so the overlay may be the cause.
        flags.overlay_enabled = false;
        flags.overlay_safe_mode = true;
    }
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
        overlay_ui: flags.overlay_ui.clone(),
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
            "channel": crate::boot_state::release_channel(),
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
    let mut settings_problem = BootConfig::problem(&mods_dir)
        .map(|why| format!("FableExt ignores your settings in _config/fablex.toml: {why}"));
    let unknown_settings = if settings_problem.is_none() {
        fablex_scene::config_keys::unknown_settings(&fablex_scene::safety_config::read_config_text(
            &mods_dir,
        ))
    } else {
        Vec::new()
    };
    if let Some(message) = &settings_problem {
        emit_log(
            &mods_dir,
            cw,
            &serde_json::json!({
                "code": "FX-W005",
                "level": "warn",
                "component": "fablex-stage",
                "message": message,
            })
            .to_string(),
        );
    }
    for unknown in &unknown_settings {
        emit_log(
            &mods_dir,
            cw,
            &serde_json::json!({
                "code": "FX-W005",
                "level": "warn",
                "component": "fablex-stage",
                "message": format!("FableExt ignores a setting in _config/fablex.toml: {unknown}"),
            })
            .to_string(),
        );
    }
    // On screen only for a likely typo: a setting of a newer FableExt is not worth a warning.
    if let Some(typo) = unknown_settings.iter().find(|u| u.suggestion.is_some()) {
        settings_problem = Some(format!(
            "FableExt ignores a setting in _config/fablex.toml: {typo}"
        ));
    }
    emit_log(&mods_dir, cw, &build_identity_log_line(&identity));
    if flags.overlay_safe_mode {
        emit_log(
            &mods_dir,
            cw,
            &serde_json::json!({
                "code": FX_E310_CODE,
                "level": "warn",
                "component": "fablex-stage",
                "message": "The overlay is off: safe mode, `ui.overlay_enabled = false`, or the last starts did not finish"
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
    let unshown = crate::player_message::take_unshown_save_warnings(&mods_dir);
    if !unshown.is_empty() {
        for warning in &unshown {
            // `fablex doctor` reads the log of the last start only.
            emit_log(
                &mods_dir,
                cw,
                &serde_json::json!({
                    "code": warning.code,
                    "level": "warn",
                    "component": "fablex-cosave",
                    "message": format!("Not shown in an earlier session: {}", warning.message),
                })
                .to_string(),
            );
        }
        crate::player_message::queue(crate::player_message::save_warnings_text(&unshown));
    }
    let mut boot_notice: Option<(&'static str, String)> = None;
    if loop_decision.boot_loop_guarded {
        let msg = match effective_safe_mode {
            BootSafeMode::NoMods => format!(
                "Boot-loop guard escalated to no_mods after {} unfinished starts; zero mods loaded so the game can start cleanly",
                loop_decision.prior_unfinished_starts
            ),
            _ => format!(
                "Boot-loop guard active: skipping native plugins because the last {} starts did not finish",
                loop_decision.prior_unfinished_starts
            ),
        };
        emit_log(
            &mods_dir,
            cw,
            &serde_json::json!({
                "code": "FX-W080",
                "level": "warn",
                "component": "fablex-stage",
                "unfinished_starts": loop_decision.prior_unfinished_starts,
                "safe_mode": effective_safe_mode.as_str(),
                "message": msg,
            })
            .to_string(),
        );
        if effective_safe_mode == BootSafeMode::NoMods {
            crate::player_message::queue(crate::player_message::started_without_mods_text(
                loop_decision.prior_unfinished_starts,
            ));
        }
        boot_notice = Some(("FX-W080", msg));
    } else if effective_safe_mode != BootSafeMode::Off {
        let msg = match effective_safe_mode {
            BootSafeMode::NoMods => {
                "Boot safe mode active (no_mods): FableExt started with zero mods loaded. Co-save I/O is off. Use a separate game save slot to avoid stale mod data."
            }
            BootSafeMode::NoNative => {
                "Boot safe mode active (no_native): FableExt started without native plugins"
            }
            BootSafeMode::Off => "",
        };
        emit_log(
            &mods_dir,
            cw,
            &serde_json::json!({
                "code": "FX-W081",
                "level": "warn",
                "component": "fablex-stage",
                "safe_mode": effective_safe_mode.as_str(),
                "one_shot": once_safe_mode.is_some(),
                "message": msg,
            })
            .to_string(),
        );
        boot_notice = Some(("FX-W081", msg.to_owned()));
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
        live_databases: boot_cfg.database_live_patches,
        excluded_mods: user_disabled_mods.clone(),
        originals: Some(Arc::new(crate::originals::GameFiles::new(
            std::env::current_exe().ok().as_deref(),
            &mods_dir,
        ))),
        ..SceneCheckOptions::default()
    };
    let check_opts_for_stage1 = check_opts.clone();
    let mut patch_warnings = BTreeSet::new();
    let mut installed_save_owners = fablex_scene::solver::DiscoveredOwners::default();
    let mut boot_conflicts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    log_startup_step(
        &mods_dir,
        cw,
        &mut startup_phases,
        "Stage 0: setup",
        stage0_started.elapsed(),
    );
    let preflight_t0 = Instant::now();
    let (
        resolved_mods,
        load_order,
        disabled_mods,
        disabled_codes,
        disabled_reasons,
        patched_documents,
        patched_originals,
        database_plans,
        vfs,
        content_reg,
        quest_graphs,
        spatial_deltas,
        content_diags,
        addressing,
        game_update_notice_msg,
    ) = if effective_safe_mode == BootSafeMode::NoMods {
        let addr_t0 = Instant::now();
        let (addressing, addr_log) = crate::addressing::boot_for_runtime(&mods_dir, &*bridge);
        log_startup_step(
            &mods_dir,
            cw,
            &mut startup_phases,
            "Stage 0: addressing",
            addr_t0.elapsed(),
        );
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
        let mut game_update_notice_msg = None;
        if let Some(res) = addressing.resolution() {
            let steam_build = Some(bridge.build_info().steam_build_id).filter(|b| *b != 0);
            if let Some(msg) = crate::addressing::game_update_notice(res, steam_build, 0) {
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
                game_update_notice_msg = Some(msg);
            }
        }
        (
            Vec::new(),
            Vec::new(),
            BTreeSet::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            Default::default(),
            Default::default(),
            fablex_scene::QuestGraphRegistry::default(),
            fablex_scene::SpatialDeltaRegistry::default(),
            Vec::new(),
            addressing,
            game_update_notice_msg,
        )
    } else {
        let isolated = crate::isolation::check_with_discovery(&mods_dir, &check_opts, |scan| {
            installed_save_owners = scan;
        });
        log_startup_step(
            &mods_dir,
            cw,
            &mut startup_phases,
            "Stage 0: preflight",
            preflight_t0.elapsed(),
        );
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
                disabled_reasons.insert(
                    id.clone(),
                    fablex_settings_menu::SWITCHED_OFF_BY_PLAYER.to_owned(),
                );
                emit_log(
                    &mods_dir,
                    cw,
                    &serde_json::json!({
                        "level": "info",
                        "component": "fablex-stage",
                        "mod_id": id,
                        "message": format!("Mod '{id}' is switched off by the player, so it was not loaded"),
                    })
                    .to_string(),
                );
            }
        }
        for diag in &outcome.report.diagnostics {
            // Report unresolved asset failures only for the final plan after ID gating.
            if unattributed_asset_error(diag) {
                continue;
            }
            if matches!(diag.code, ErrorCode::FxW217 | ErrorCode::FxW218) {
                patch_warnings.insert(diag.what.clone());
            }
            if diag.mods.len() >= 2
                || diag.severity == fablex_scene::Severity::Warning
                || diag.code == ErrorCode::FxE202
            {
                let summary = format!("[{}] {}", diag.code.as_str(), diag.what);
                for mid in &diag.mods {
                    let list = boot_conflicts.entry(mid.clone()).or_default();
                    if list.len() < 6 && !list.contains(&summary) {
                        list.push(summary.clone());
                    }
                }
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
        let addr_t0 = Instant::now();
        let (addressing, addr_log) = crate::addressing::boot_for_runtime(&mods_dir, &*bridge);
        log_startup_step(
            &mods_dir,
            cw,
            &mut startup_phases,
            "Stage 0: addressing",
            addr_t0.elapsed(),
        );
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
                    let reason = "it needs game functions that FableExt does not know in this version of the game";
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
        log_patch_warnings(&outcome.report.diagnostics, &mut patch_warnings, |line| {
            emit_log(&mods_dir, cw, line)
        });

        // FX-W070: one plain line for players when the game build is newer than the ID table.
        let mut game_update_notice_msg = None;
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
                game_update_notice_msg = Some(msg);
            }
        }

        (
            outcome.resolved_mods,
            outcome.report.load_order,
            disabled_mods,
            disabled_codes,
            disabled_reasons,
            outcome.patched_documents,
            outcome.patched_originals,
            outcome.database_plans,
            outcome.vfs,
            outcome.content,
            outcome.quest_graphs,
            outcome.spatial_deltas,
            outcome.report.diagnostics,
            addressing,
            game_update_notice_msg,
        )
    };

    // Publish load order to the breadcrumb table before mounting VFS overrides so every file
    // redirect resolves its owning mod index off the hot path (F-51).
    fablex_bridge_api::breadcrumbs::set_load_order(&load_order);

    // Construct the notice queue before Stage 0 VFS/cache materialization so `FX-W431`
    // asset-breaker refusals and crash-strike disable notices reach the in-game overlay.
    let notices = Arc::new(crate::notices::NoticeQueue::new());

    // Patched cache files and VFS overrides must be live before the game opens any file.
    let vfs_t0 = Instant::now();
    let build_key = identity
        .info
        .exe_sha256
        .as_deref()
        .unwrap_or(identity.info.exe_version.as_str());
    if let Err(err) = materialize_cache_and_vfs(
        &mods_dir,
        &patched_documents,
        &patched_originals,
        &vfs,
        &load_order,
        build_key,
        &bridge,
        &mut tx,
        Some(&notices),
        boot_cfg.vfs_strict_format_check,
    ) {
        let report = tx.rollback(err.clone(), load_order.clone());
        bridge.shutdown();
        if !crate::player_message::can_write(&mods_dir) {
            crate::player_message::queue(crate::player_message::cannot_write_text(&mods_dir));
        }
        return Err(format!(
            "FX-E407: cache/VFS mount failed ({err}); rolled back {} steps",
            report.reverted_steps.len()
        ));
    }
    log_startup_step(
        &mods_dir,
        cw,
        &mut startup_phases,
        "Stage 0: VFS & cache",
        vfs_t0.elapsed(),
    );
    if boot_cfg.uses_databases() {
        let database_t0 = Instant::now();
        for event in start_databases(&mods_dir, &boot_cfg, database_plans) {
            emit_log(&mods_dir, cw, &database_log_line(&event));
        }
        log_startup_step(
            &mods_dir,
            cw,
            &mut startup_phases,
            "Stage 0: databases",
            database_t0.elapsed(),
        );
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
    // What the ID table has recipes for: gameplay functions (`fablex.player`), records
    // (`fablex.residents`) and values that mods change (`fablex.pipeline`).
    let gameplay_lines = install_table_gameplay(&bridge, &addressing);
    let record_lines = install_table_records(&bridge, &addressing);
    let (value_feeds, value_lines) = ValueFeeds::prepare(&bridge, &addressing);
    let table_lines = gameplay_lines.into_iter().chain(record_lines);
    for line in table_lines.chain(value_lines) {
        emit_log(
            &mods_dir,
            cw,
            &serde_json::json!({
                "code": "FX-I030",
                "level": "info",
                "component": "fablex-addrlib",
                "message": line,
            })
            .to_string(),
        );
    }
    // Lifecycle hooks (game.world_loaded / save_game / load_game) once their IDs exist.
    let lifecycle_t0 = Instant::now();
    let lifecycle = crate::lifecycle::bind(&addressing);
    for line in lifecycle.log_lines() {
        emit_log(&mods_dir, cw, &line);
    }
    if let Some(line) = bind_tick_source(&addressing, boot_cfg.tick_source) {
        emit_log(&mods_dir, cw, &line.to_string());
    }
    log_startup_step(
        &mods_dir,
        cw,
        &mut startup_phases,
        "Stage 0: lifecycle",
        lifecycle_t0.elapsed(),
    );
    log_startup_step(
        &mods_dir,
        cw,
        &mut startup_phases,
        "Stage 0: total",
        stage0_started.elapsed(),
    );

    let stage0_ended_at = Instant::now();
    let selftest_disabled = disabled_codes.clone();
    let rt = StageRuntime {
        mods_dir,
        check_opts: check_opts_for_stage1,
        patch_warnings,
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
        value_feeds,
        lifecycle,
        current_save: None,
        awaiting_save_path: false,
        pause_noticed: AtomicBool::new(false),
        undrawn_save_warning: AtomicU64::new(0),
        save_found_by_reading: false,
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
        notices,
        startup_phases,
        boot_conflicts,
        stage0_started_at: stage0_started,
        stage0_ended_at,
        stage1_started_at: None,
        quest_engine: Arc::new(fablex_scene::QuestGraphEngine::new(quest_graphs)),
        spatial_deltas: Arc::new(spatial_deltas),
    };
    if let Some((code, msg)) = boot_notice {
        rt.notices.push_with_duration(
            code,
            None,
            crate::notices::NoticeSeverity::Warn,
            msg,
            0,
            Duration::from_secs(12),
        );
    }
    if let Some(msg) = settings_problem {
        rt.notices.push_with_duration(
            "FX-W005",
            None,
            crate::notices::NoticeSeverity::Warn,
            msg,
            0,
            Duration::from_secs(12),
        );
    }
    if let Some(msg) = game_update_notice_msg {
        rt.notices.push_with_duration(
            "FX-W070",
            None,
            crate::notices::NoticeSeverity::Warn,
            msg,
            0,
            Duration::from_secs(12),
        );
    }
    if let Some(crash_name) = find_recent_crash_report(&rt.mods_dir, Duration::from_secs(600)) {
        rt.notices.push_with_duration(
            "FX-I015",
            None,
            crate::notices::NoticeSeverity::Info,
            format!(
                "Crash report from last session saved in _runtime/crash_reports/{crash_name} (press F10 for Support Summary)"
            ),
            0,
            Duration::from_secs(12),
        );
    }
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
/// Starts what `[database]` asks for, or follows a new set of patches.
fn start_databases(
    mods_dir: &Path,
    config: &BootConfig,
    plans: BTreeMap<VPath, fablex_scene::PatchPlan>,
) -> Vec<crate::game_db::Event> {
    let backend = crate::addressing::platform_backend_for(crate::core_runtime::active());
    let allowed = !crate::addressing::game_hooks_blocked();
    let wanted = crate::game_db::Wanted {
        plans,
        list_tables: config.database_list_tables,
    };
    crate::game_db::start(mods_dir, wanted, allowed.then_some(backend))
}

/// Logs what the database layer did, and writes the list of tables when there is a new one.
fn report_databases(rt: &StageRuntime) {
    if !rt.boot_cfg.uses_databases() {
        return;
    }
    let mut events = crate::game_db::take_events();
    match crate::game_db::write_tables(&rt.mods_dir) {
        Ok(event) => events.extend(event),
        Err(why) => events.push(crate::game_db::Event::info(why)),
    }
    for event in events {
        rt.log(&database_log_line(&event));
    }
}

fn database_log_line(event: &crate::game_db::Event) -> String {
    let mut line = serde_json::json!({
        "level": if event.code.is_some() { "warn" } else { "info" },
        "component": "fablex-database",
        "message": event.message,
    });
    if let Some(code) = event.code {
        line["code"] = code.into();
    }
    if !event.mods.is_empty() {
        line["mods"] = event.mods.clone().into();
    }
    line.to_string()
}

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

/// Gives `bridge` the gameplay functions the ID table has recipes for on this build.
/// Returns the log lines saying which are on and why others are off.
fn install_table_gameplay(
    bridge: &ForzaTechBridge,
    addressing: &Arc<crate::addressing::AddressingHost>,
) -> Vec<String> {
    use fablex_bridge_api::{GameplayBridge, GameplayOp};
    let Some(table) = addressing.table().filter(|t| !t.gameplay.is_empty()) else {
        return Vec::new();
    };
    let addr: Arc<dyn fablex_addrlib::Addressing> = Arc::clone(addressing) as _;
    let (gameplay, off) = fablex_addrlib::TableGameplay::new(&addr, table.gameplay.clone());
    let on: Vec<&str> = GameplayOp::ALL
        .into_iter()
        .filter(|op| gameplay.as_ref().is_some_and(|g| g.supports(*op)))
        .map(GameplayOp::as_str)
        .collect();
    let mut lines = vec![format!(
        "gameplay functions on for this build: {}",
        if on.is_empty() {
            "none".to_owned()
        } else {
            on.join(", ")
        }
    )];
    lines.extend(
        off.iter()
            .map(|(recipe, why)| format!("gameplay recipe '{recipe}' is off: {why}")),
    );
    if let Some(gameplay) = gameplay {
        bridge.install_gameplay(Box::new(gameplay));
    }
    lines
}

/// Gives `bridge` the residents and settlements the ID table describes on this build.
/// Returns the log lines saying which are on and why others are off.
fn install_table_records(
    bridge: &ForzaTechBridge,
    addressing: &Arc<crate::addressing::AddressingHost>,
) -> Vec<String> {
    use fablex_bridge_api::{RecordKind, WorldRecords};
    let Some(table) = addressing.table().filter(|t| !t.records.is_empty()) else {
        return Vec::new();
    };
    let addr: Arc<dyn fablex_addrlib::Addressing> = Arc::clone(addressing) as _;
    let (records, off) = fablex_addrlib::TableRecords::new(&addr, table.records.clone());
    let mut lines: Vec<String> = RecordKind::ALL
        .into_iter()
        .filter_map(|kind| {
            let r = records.as_ref().filter(|r| r.supports(kind))?;
            Some(format!(
                "{} can be read on this build, with: {}",
                kind.as_str(),
                r.fields(kind).join(", ")
            ))
        })
        .collect();
    lines.extend(
        off.iter()
            .map(|(part, why)| format!("record recipe '{part}' is off: {why}")),
    );
    if let Some(records) = records {
        bridge.install_records(Box::new(records));
    }
    lines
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

/// Returns the newest `crash_report_*.zip` filename under `<mods_dir>/_runtime/crash_reports/`
/// modified within `max_age`, if any, so the player sees an in-game notice after a crash.
fn find_recent_crash_report(mods_dir: &Path, max_age: Duration) -> Option<String> {
    let dir = mods_dir.join("_runtime").join("crash_reports");
    let now = std::time::SystemTime::now();
    fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.starts_with("crash_report_") || !name.ends_with(".zip") {
                return None;
            }
            let meta = e.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let modified = meta.modified().ok()?;
            let age = now.duration_since(modified).ok()?;
            (age <= max_age).then_some((modified, name))
        })
        .max_by_key(|(t, _)| *t)
        .map(|(_, name)| name)
}

pub(crate) fn boot_stage1_locked(rt: &mut StageRuntime, trigger: &str) {
    if rt.live.is_some() || rt.disarmed {
        return;
    }
    let stage1_started = Instant::now();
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
    rt.stage1_started_at = Some(stage1_started);
    let waited = stage1_started.saturating_duration_since(rt.stage0_ended_at);
    rt.log_startup_step("Waiting for the first frame", waited);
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

    // Spawn background flight-recorder chunk writer (`_runtime/flight/chunk_*.jsonl`, F-77)
    // and wrap the bridge for `ScriptHost` so live sessions populate crash-bundle flight chunks.
    let flight_dir = mods_dir.join("_runtime").join("flight");
    let flight_writer = crate::flight_recorder::FlightChunkWriter::spawn(
        &flight_dir,
        crate::flight_recorder::DEFAULT_CHUNK_FRAMES,
    )
    .ok()
    .map(Arc::new);
    let recording_bridge = flight_writer.as_ref().map(|writer| {
        Arc::new(fablex_bridge_api::RecordingBridge::new(
            Arc::clone(&rt.bridge),
            Arc::clone(writer) as Arc<dyn fablex_bridge_api::RecordSink>,
        ))
    });
    let script_bridge: Arc<dyn EngineBridge> = match recording_bridge.as_ref() {
        Some(rb) => Arc::clone(rb) as Arc<dyn EngineBridge>,
        None => rt.bridge.clone(),
    };

    // Shared script host state (event bus, co-saves) used by both tiers.
    // The co-save store stays in memory and is written to disk when the game
    // saves (`notify_game_saved`), and replaced when it loads one (`notify_game_loaded`).
    let cfg_override_dir = mods_dir.join("_config");
    let mut empty_store = CoSaveStore::new();
    rt.boot_cfg.apply_cosave_limits(&mut empty_store);
    empty_store.set_journal_enabled(true);
    let cosave = Arc::new(Mutex::new(empty_store.clone()));
    let script_host = Arc::new(ScriptHost::new(ScriptHostOptions {
        engine_bridge: script_bridge,
        multiplexer: Arc::new(fablex_scene::CallbackMultiplexer::new()),
        cosave: Arc::clone(&cosave),
        // Always set: `fablex.config.set` and the settings menu create `_config/` on first save.
        config_override_dir: Some(cfg_override_dir.clone()),
    }));
    script_host.set_ui_locale(rt.flags.ui_locale.clone());
    script_host.enable_debounced_config_writes(fablex_script::DEFAULT_CONFIG_WRITE_DEBOUNCE);
    script_host.set_addressing(
        crate::addressing::active().map(|a| a as Arc<dyn fablex_addrlib::Addressing>),
    );
    // `fablex.ui` windows for Lua mods; without the overlay they stay inert objects.
    if rt.flags.overlay_enabled {
        script_host.set_overlay_ui(Some(Arc::clone(rt.bridge.overlay_ui())));
        if let Err(err) = crate::notices::NoticeQueue::register_overlay_panel(
            Arc::clone(&rt.notices),
            rt.bridge.overlay_ui(),
        ) {
            warn!("the overlay cannot show FableExt's notices: {err}");
        }
    }
    script_host.set_content(Some(Arc::new(rt.content.without_mods(&rt.disabled_mods))));
    // Register declared `manifest.keybinds` on the overlay registry so conflict lists and UI see them.
    {
        use fablex_bridge_api::FableUiBridge as _;
        let overlay = rt.bridge.overlay_ui();
        for resolved in &rt.resolved_mods {
            if rt.disabled_mods.contains(&resolved.mod_id) {
                continue;
            }
            for kb in &resolved.manifest.keybinds {
                let _ = overlay.register_keybind(&resolved.mod_id, kb);
            }
        }
    }
    // Wire `QuestGraphEngine` to the shared event bus so `fablex.quest.event` executes
    // deterministic co-save-backed quest transitions.
    if !rt.quest_engine.registry().is_empty() {
        let engine = Arc::clone(&rt.quest_engine);
        let cosave_q = Arc::clone(&cosave);
        let bus_q = Arc::clone(script_host.event_bus());
        let bridge_q = Arc::clone(&rt.bridge);
        let _ = script_host.event_bus().subscribe(
            "fablex.quest",
            "fablex.quest.event",
            Arc::new(move |_topic, payload| {
                let Some(graph_id) = payload.get("graph_id").and_then(|v| v.as_str()) else {
                    return;
                };
                let Some(event) = payload.get("event").and_then(|v| v.as_str()) else {
                    return;
                };
                let actuators = bridge_q.query_actuators();
                let outcome = {
                    let mut store = cosave_q.lock().unwrap_or_else(|e| e.into_inner());
                    engine.fire_event(&mut store, graph_id, event, actuators)
                };
                if let Ok(Some(step)) = outcome {
                    let _ = bus_q.emit(
                        "fablex.quest.transition",
                        &serde_json::json!({
                            "graph_id": step.graph_id,
                            "mod_id": step.mod_id,
                            "previous_state": step.previous_state,
                            "current_state": step.current_state,
                            "completed": step.completed,
                        }),
                    );
                }
            }),
        );
    }
    if !rt.spatial_deltas.regions().is_empty() {
        let regions: Vec<&str> = rt
            .spatial_deltas
            .regions()
            .keys()
            .map(String::as_str)
            .collect();
        rt.log(
            &serde_json::json!({
                "level": "info",
                "component": "fablex-spatial",
                "region_count": regions.len(),
                "regions": regions,
                "message": format!("Loaded composed spatial deltas for {} world region(s)", regions.len()),
            })
            .to_string(),
        );
    }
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
    let interop_state = crate::native_interop::NativeInteropState::with_save_policy(&script_host);
    let explorer = crate::addressing::active().map(|host| {
        let explorer: Arc<dyn fablex_bridge_api::Explorer> =
            Arc::new(crate::explorer_window::GameExplorer::for_game(host));
        crate::explorer_window::attach(Arc::clone(&explorer));
        explorer
    });
    let new_console = || {
        let console = fablex_script::Console::new(Arc::clone(&script_host))
            .with_id_source(Arc::new(crate::console_window::AddressingIds))
            .with_native_perf(crate::console_window::native_perf_source(
                interop_state.timings(),
            ));
        match &explorer {
            Some(explorer) => console.with_explorer(Arc::clone(explorer)),
            None => console,
        }
    };
    let live_link = rt
        .boot_cfg
        .dev_live_link
        .then(|| start_live_link(rt, &script_host, new_console()))
        .flatten();
    let console = new_console();
    let history_path = mods_dir.join("_runtime").join("console_history.txt");
    crate::console_window::attach_with_history(console, Some(history_path));
    // The self-test listens before any plugin or script loads, so boot-time reports count.
    crate::selftest::attach_event_bus(script_host.event_bus());

    // Native plugins load before Lua so a failing plugin disables its dependents before any
    // of their scripts run.
    let native_t0 = Instant::now();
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
        merged_configs: Arc::new(Mutex::new(merged_configs)),
        domain_available: domain_availability_array(&*rt.bridge),
        interop: Arc::clone(script_host.interop()),
        leases: Arc::clone(script_host.leases()),
        morphs: Arc::clone(script_host.morphs()),
        pipelines: Arc::clone(script_host.pipelines()),
        overlay: Arc::clone(rt.bridge.overlay_ui()),
        interop_state,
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
    script_host.set_native_states(native_plugins.supervisor_states_handle());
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
    let crashed_plugins = if skip_native_plugins {
        BTreeMap::new()
    } else {
        crashed_plugins(rt, &resolved_mods)
    };
    for resolved in &resolved_mods {
        if rt.disabled_mods.contains(&resolved.mod_id) {
            continue;
        }
        let (Some(mod_dir), Some(tiers)) = (&resolved.mod_dir, &resolved.manifest.tiers) else {
            continue;
        };
        if let Some(crash) = crashed_plugins.get(&resolved.mod_id) {
            let reason = crash.reason();
            rt.notices.push(
                PLUGIN_CRASHES_CODE,
                Some(resolved.mod_id.clone()),
                crate::notices::NoticeSeverity::Warn,
                format!("'{}' is off: {reason}", resolved.manifest.name),
                0,
            );
            disable_plugin_mod(
                rt,
                &mut native_plugins,
                &resolved_mods,
                &resolved.mod_id,
                PLUGIN_CRASHES_CODE,
                &reason,
            );
            continue;
        }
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
        let mod_t0 = Instant::now();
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
                disable_plugin_mod(
                    rt,
                    &mut native_plugins,
                    &resolved_mods,
                    &resolved.mod_id,
                    "FX-E406",
                    &format!("native plugin '{}' failed: {err}", dll_path.display()),
                );
                break;
            }
        }
        if !tiers.plugins.is_empty() {
            rt.log(&startup_step_line(
                "Native plugins",
                Some(&resolved.mod_id),
                mod_t0.elapsed(),
            ));
        }
    }
    rt.log_startup_step("Stage 1: native plugins", native_t0.elapsed());

    // Stage 0 already mounted every enabled mod's data patches and VFS files. If a plugin
    // failure disabled mods here, remount without them so the game never reads half a mod.
    if rt.disabled_mods.len() != disabled_before_plugins {
        tx = remount_without_disabled(rt, tx);
    }

    // Tier 2 Lua 5.4 VMs (with per-mod quarantine isolation) for enabled mods.
    let lua_t0 = Instant::now();
    let lua_mods: Vec<ResolvedMod> = resolved_mods
        .iter()
        .filter(|m| !rt.disabled_mods.contains(&m.mod_id))
        .cloned()
        .collect();
    script_host.load_resolved_mods_timed(&lua_mods, Some(&mut tx), &mut |mod_id, took| {
        rt.log(&startup_step_line("Lua scripts", Some(mod_id), took));
    });
    rt.log_startup_step("Stage 1: Lua VMs", lua_t0.elapsed());
    let boot_diags = script_host.diagnostics_batch(0);
    for diag in boot_diags.entries {
        rt.log(&script_diagnostic_log_line(&diag));
    }
    let boot_logs = script_host.logs_batch(0);
    crate::runtime_log::note_dropped(boot_diags.missed + boot_logs.missed);
    for entry in boot_logs.entries {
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

    let native_configs = native_plugins.merged_configs_handle();
    let native_states = Some(native_plugins.supervisor_states_handle());
    let native_timings = Some(native_plugins.timings_handle());

    rt.transaction_log = Some(tx);
    rt.live = Some(LiveRuntime {
        script_host: Arc::clone(&script_host),
        cosave,
        empty_store,
        native_plugins,
        hot_reloader,
        live_link,
        flight_writer,
        recording_bridge: recording_bridge.clone(),
        script_diag_seq: boot_diags.next,
        script_log_cursor: boot_logs.next,
    });
    update_crashwatch_snapshots(rt);

    rt.log_startup_step("Stage 1: ready", stage1_started.elapsed());
    let init_t0 = Instant::now();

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
        &rt.resolved_mods,
        &rt.disabled_mods,
        native_configs,
        native_states,
        native_timings,
        rt.startup_phases.clone(),
        rt.flags.ui_locale.as_deref(),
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
    if let Some(ref rb) = recording_bridge {
        rb.record_lifecycle("on_init");
    }
    let _ = script_host.dispatch_lifecycle_global("on_init", None);
    let mut pre_ctx = HookContext::new(HookPoint::WorldPreInit);
    script_host.dispatch_hook(&HookPoint::WorldPreInit, &mut pre_ctx);
    rt.bridge
        .dispatch_hook(HookPoint::WorldPreInit, &mut pre_ctx);
    if let Some(ref rb) = recording_bridge {
        rb.record_lifecycle("on_world_pre_init");
    }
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
    // Finish the `.fablex.pending` co-saves of an interrupted session, and start to watch which
    // files the game opens in its save folder.
    let save_folder = rt.save_folder().filter(|_| !rt.in_recovery());
    let observer = fablex_bridge_api::level0_save_observer();
    observer.set_save_folder(
        save_folder.as_ref().map(|(dir, _)| dir.as_path()),
        save_folder.as_ref().and_then(|(_, files)| files.as_deref()),
    );
    if !rt.in_recovery() {
        rt.cosave_folder().prune(COSAVES_KEPT_WITHOUT_SAVE);
        rt.cosave_folder().remove_abandoned_writes();
    }
    if save_folder.is_some() {
        discover_pending_cosaves(rt);
        reconcile_pending_cosaves_locked(rt, true);
    }
    // Only now, because the names in use tell whether an earlier session had begun to move one.
    if !rt.in_recovery() {
        rt.cosave_folder().prune_interrupted(INTERRUPTED_SAVES_KEPT);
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
            disabled_reasons: rt.disabled_reasons.clone(),
        },
    );
    if let Some(msg) = mods_off_notice(&rt.disabled_codes) {
        let frame = rt.notices.current_frame();
        rt.notices.push_with_duration(
            "FX-E407",
            None,
            crate::notices::NoticeSeverity::Warn,
            msg,
            frame,
            Duration::from_secs(15),
        );
    }
    rt.log_startup_step("Stage 1: on_init", init_t0.elapsed());
    info!("FableExt Stage 1 complete ({trigger})");
    crate::runtime_log::flush_active();
}

/// What the player reads on screen when FableExt switched mods off because of a problem.
/// `codes` does not hold the mods the player switched off.
fn mods_off_notice(codes: &BTreeMap<String, Vec<String>>) -> Option<String> {
    const NAMED: usize = 4;
    if codes.is_empty() {
        return None;
    }
    let names: Vec<&str> = codes.keys().take(NAMED).map(String::as_str).collect();
    let more = match codes.len() - names.len() {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    let what = if codes.len() == 1 {
        "1 mod is".to_owned()
    } else {
        format!("{} mods are", codes.len())
    };
    Some(format!(
        "{what} switched off because of a problem: {}{more}. Press F10 and open Mod Status to see why.",
        names.join(", ")
    ))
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
    PRESENT_US_WITHOUT_UPDATE.store(0, Ordering::Release);
}

/// Picks the tick source from `[boot] tick_source` (`None` = `auto`) and the ID table, and hooks
/// `game.update` if that is it. Returns a log line if there is something to report.
pub fn bind_tick_source(
    addressing: &crate::addressing::AddressingHost,
    configured: Option<TickSource>,
) -> Option<serde_json::Value> {
    set_active_tick_source(TickSource::Present);
    if configured == Some(TickSource::Present) {
        return None;
    }
    let bound = crate::lifecycle::bind_game_update(
        addressing,
        Arc::new(|dt| {
            let _ = on_tick_from_source(TickSource::GameUpdate, dt);
        }),
    );
    let (code, level, message) = match bound {
        Ok(true) => {
            set_active_tick_source(TickSource::GameUpdate);
            ("FX-I060", "info", "Tick source: game.update".to_owned())
        }
        Ok(false) if configured.is_none() => return None,
        Ok(false) => (
            "FX-W060",
            "warn",
            "tick_source = \"game_update\" is set, but game.update is not in the ID table yet; keeping present".to_owned(),
        ),
        Err(why) => (
            "FX-W060",
            "warn",
            format!("Lifecycle hook not bound: {why}; keeping present tick source"),
        ),
    };
    Some(serde_json::json!({
        "code": code,
        "level": level,
        "component": "fablex-lifecycle",
        "message": message,
        "id": crate::lifecycle::ID_GAME_UPDATE,
    }))
}

/// `Present` takes over when the game has not called `game.update` for this long, as in a menu
/// or a loading screen, or when the ID names the wrong function.
const UPDATE_SILENT_US: u64 = 1_000_000;

/// Frame time that `Present` has seen since the last `game.update`.
static PRESENT_US_WITHOUT_UPDATE: AtomicU64 = AtomicU64::new(0);

/// Returns `true` if `source` may tick now.
fn may_tick(source: TickSource, dt_seconds: f32) -> bool {
    match (active_tick_source(), source) {
        (TickSource::Present, TickSource::Present) => true,
        (TickSource::Present, TickSource::GameUpdate) => false,
        (TickSource::GameUpdate, TickSource::GameUpdate) => {
            PRESENT_US_WITHOUT_UPDATE.store(0, Ordering::Release);
            true
        }
        (TickSource::GameUpdate, TickSource::Present) => {
            let frame_us = (dt_seconds.clamp(0.0, 0.25) * 1_000_000.0) as u64;
            let before = PRESENT_US_WITHOUT_UPDATE.fetch_add(frame_us, Ordering::AcqRel);
            if before < UPDATE_SILENT_US && before + frame_us >= UPDATE_SILENT_US {
                static TOLD: std::sync::Once = std::sync::Once::new();
                TOLD.call_once(|| {
                    crate::runtime_log::enqueue_active_raw(
                        serde_json::json!({
                            "code": "FX-I060",
                            "level": "info",
                            "component": "fablex-lifecycle",
                            "message": "The game has not called game.update for a second; Present ticks mods until it does",
                            "id": crate::lifecycle::ID_GAME_UPDATE,
                        })
                        .to_string(),
                    );
                });
            }
            before + frame_us >= UPDATE_SILENT_US
        }
    }
}

/// Drives one frame tick from `source` (`Present` or `GameUpdate`, `#271`).
///
/// Returns `false` if it is not `source`'s turn or if another tick is already in
/// flight (guaranteeing ticks from the two sources can never overlap).
pub fn on_tick_from_source(source: TickSource, dt_seconds: f32) -> bool {
    if !may_tick(source, dt_seconds) {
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
                if let Some(link) = &live.live_link {
                    link.forget();
                }
                if let Some(ref rb) = live.recording_bridge {
                    rb.record_lifecycle("on_shutdown");
                }
                // The game can close from a thread that is not the frame thread.
                live.native_plugins.bind_current_thread();
                live.script_host.game_closing();
                live.script_host.flush_config_writes();
            }
            drain_script_logs_and_diagnostics_locked(rt);
            if let Some(ref live) = rt.live {
                if let Some(ref writer) = live.flight_writer {
                    writer.shutdown();
                }
            }
            // A clean session with at least one ticked frame resets non-disabled asset crash streaks.
            if rt.frames_ticked > 0 {
                let mut strikes = crate::asset_breaker::AssetStrikes::load(&rt.mods_dir);
                if !strikes.files.is_empty() {
                    strikes.record_clean_session();
                    let _ = strikes.save(&rt.mods_dir);
                }
                if !rt.boot_health_cleared
                    && rt.boot_loop_guarded
                    && rt.effective_safe_mode == BootSafeMode::NoMods
                {
                    crate::boot_state::mark_boot_healthy(&rt.mods_dir);
                    rt.boot_health_cleared = true;
                }
            }
        }
        // Flush recon VFS events and write final `recon_report.json` before ExitProcess terminates
        // (ForzaTechBridge::drop is not invoked on ExitProcess).
        if rt.flags.recon_enabled {
            rt.bridge.recon().flush_vfs_events();
            if let Err(err) = rt.bridge.recon().write_report_json() {
                warn!("Failed writing recon_report.json on ExitProcess: {err}");
            }
        }
    }
    drop(guard);
    crate::runtime_log::flush_active();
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
    let tick_started = Instant::now();
    if rt.live.is_none() || rt.exited {
        return;
    }
    apply_lifecycle_events_locked(rt);
    report_databases(rt);
    if !rt.pending_saves.is_empty() {
        reconcile_pending_cosaves_locked(rt, false);
    }
    cosave::forget_drawn_save_warnings(rt);
    let Some(live) = rt.live.as_mut() else {
        return;
    };
    rt.frames_ticked += 1;
    fablex_bridge_api::breadcrumbs::set_current_frame(rt.frames_ticked as u32);
    if let Some(ref rb) = live.recording_bridge {
        rb.record_frame(rt.frames_ticked, dt_seconds);
    }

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
        let native_configs = live.native_plugins.merged_configs_handle();
        let events = reloader.process_reloads_detailed(&live.script_host, native_configs.as_ref());
        for ev in events {
            let msg = if !ev.ok && live.script_host.is_save_disabled(&ev.mod_id) {
                format!(
                    "Skipped reload of '{}' because it is disabled for this save. Retry after loading a compatible save.",
                    ev.mod_id
                )
            } else {
                ev.detail
            };
            let line = serde_json::json!({
                "code": if ev.ok { "FX-I020" } else { "FX-E401" },
                "level": if ev.ok { "info" } else { "error" },
                "component": "fablex-hot-reload",
                "mod_id": ev.mod_id,
                "kind": format!("{:?}", ev.kind),
                "reloaded": ev.ok,
                "running": ev.running.as_str(),
                "message": msg,
            })
            .to_string();
            emit_log(&rt.mods_dir, rt.crashwatch.as_ref(), &line);
            rt.notices.push(
                if ev.ok { "FX-I020" } else { "FX-E401" },
                Some(ev.mod_id),
                if ev.ok {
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

    // One picture of the keyboard and mouse per frame, for native plugins.
    rt.bridge.overlay_ui().begin_input_frame();

    // Dispatch non-captured key presses collected from the overlay input hook to mod keybinds.
    for (vk_code, scan, mods) in rt.bridge.overlay_ui().drain_pending_key_presses() {
        let _ = live.script_host.dispatch_key_press(vk_code, scan, mods);
    }

    // Lua: `tick` hooks, `on_tick`, timers and tasks, inside the shared frame budget.
    rt.notices.set_frame(rt.frames_ticked);
    // Before the mods run, but after a reload changed which values they want.
    for (level, message) in rt.value_feeds.sync(&live.script_host) {
        let line = serde_json::json!({
            "code": "FX-I030",
            "level": level,
            "component": "fablex-addrlib",
            "message": message,
        });
        emit_log(&rt.mods_dir, rt.crashwatch.as_ref(), &line.to_string());
    }
    // The self-test pauses all mods for a moment to measure FableExt without them.
    let mods_paused = crate::frame_cost::mods_paused();
    let frame = if mods_paused {
        fablex_script::FrameReport::default()
    } else {
        live.script_host.run_frame(dt_seconds)
    };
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
    if !mods_paused {
        live.native_plugins
            .tick_all_at_frame(rt.frames_ticked, dt_seconds);
    }
    let slow_mod = live.script_host.frame_settings().slow_mod;
    for (mod_id, avg_ms) in live.native_plugins.finish_timing_frame(slow_mod) {
        let msg =
            format!("Native plugin of '{mod_id}' is slow: {avg_ms:.1} ms per frame on average");
        emit_log(
            &rt.mods_dir,
            rt.crashwatch.as_ref(),
            &serde_json::json!({
                "code": "FX-W413",
                "level": "warn",
                "component": "fablex-frame",
                "mod_id": mod_id,
                "message": msg,
                "avg_ms": avg_ms,
            })
            .to_string(),
        );
        rt.notices.push(
            "FX-W413",
            Some(mod_id),
            crate::notices::NoticeSeverity::Warn,
            msg,
            rt.frames_ticked,
        );
    }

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
    if let Some(link) = rt.live.as_mut().and_then(|l| l.live_link.as_mut()) {
        link.tick(rt.frames_ticked);
    }

    // Drain runtime Lua diagnostics (errors, quarantines) and `fablex.log.*` lines to
    // `fablex.jsonl` every tick so post-boot failures reach the log file immediately (#268).
    drain_script_logs_and_diagnostics_locked(rt);

    // Require BOOT_HEALTHY_FRAMES (10 frames) or 3s of live Stage 1 ticks before clearing the
    // boot-loop guard (`#277`), so crashes during early first-frame shader/resource init still trip it.
    let healthy_enough = rt.frames_ticked >= crate::boot_state::BOOT_HEALTHY_FRAMES
        || rt
            .stage1_started_at
            .is_some_and(|t| t.elapsed() >= Duration::from_secs(3));
    if !rt.boot_health_cleared && healthy_enough && rt.effective_safe_mode != BootSafeMode::NoMods {
        crate::boot_state::mark_boot_healthy(&rt.mods_dir);
        rt.boot_health_cleared = true;
    }

    if rt.frames_ticked == 1 {
        rt.log_startup_total();
    }
    if crate::selftest::is_active() {
        let own_time = tick_started.elapsed();
        selftest_tick_locked(rt, dt_seconds);
        crate::frame_cost::selftest_step(own_time, rt.frames_ticked);
    }
    if crate::bench::is_active() {
        bench_tick_locked(rt, tick_started.elapsed(), frame.lua_time);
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

/// Starts the live link and says so in the log. A game without it plays on.
fn start_live_link(
    rt: &StageRuntime,
    script_host: &Arc<ScriptHost>,
    console: fablex_script::Console,
) -> Option<crate::live_link::LiveLink> {
    let link = crate::live_link::LiveLink::start(&rt.mods_dir, Arc::clone(script_host), console);
    let (level, message) = match &link {
        Ok(link) => (
            "info",
            format!(
                "`[dev] live_link` is on: programs of this Windows user can run Lua in this game through {}",
                link.address()
            ),
        ),
        Err(err) => ("warn", format!("the live link could not start: {err}")),
    };
    rt.log(
        &serde_json::json!({"level": level, "component": "live-link", "message": message})
            .to_string(),
    );
    link.ok()
}

/// The mods to leave out because their plugin crashed the game (`FX-W432`).
fn crashed_plugins(
    rt: &StageRuntime,
    resolved_mods: &[ResolvedMod],
) -> BTreeMap<String, fablex_scene::plugin_crashes::PluginCrash> {
    let candidates: Vec<crate::plugin_crashes::Candidate> = resolved_mods
        .iter()
        .filter(|m| !rt.disabled_mods.contains(&m.mod_id))
        .filter_map(|m| {
            let (dir, tiers) = (m.mod_dir.as_ref()?, m.manifest.tiers.as_ref()?);
            (!tiers.plugins.is_empty()).then(|| crate::plugin_crashes::Candidate {
                mod_id: m.mod_id.clone(),
                plugins: tiers.plugins.iter().map(|p| dir.join(p.as_str())).collect(),
            })
        })
        .collect();
    let info = &rt.identity.info;
    let build = format!(
        "{} {} {} {}",
        env!("CARGO_PKG_VERSION"),
        crate::boot_state::build_commit_hash().unwrap_or_default(),
        info.exe_version,
        info.steam_build_id
    );
    let config = fablex_scene::safety_config::read_config_text(&rt.mods_dir);
    let skip = !SafetySwitches::from_toml_str(&config).keep_crashed_plugins
        && !crate::plugin_crashes::bisect_running(&rt.mods_dir);
    crate::plugin_crashes::review(&rt.mods_dir, &candidates, &build, skip).unwrap_or_else(|err| {
        warn!("_runtime/plugin_crashes.json cannot be written: {err}");
        BTreeMap::new()
    })
}

/// Switches off `mod_id` and everything that requires it for this session; the rest stays.
fn disable_plugin_mod(
    rt: &mut StageRuntime,
    native_plugins: &mut NativePluginManager,
    resolved_mods: &[ResolvedMod],
    mod_id: &str,
    code: &str,
    why: &str,
) {
    for id in dependents_closure(mod_id, resolved_mods) {
        if !rt.disabled_mods.insert(id.clone()) {
            continue;
        }
        native_plugins.unload_mod(&id);
        let (code, reason) = if id == mod_id {
            (code, why.to_owned())
        } else {
            (
                "FX-E102",
                format!("requires '{mod_id}', which was disabled"),
            )
        };
        let codes = vec![code.to_owned()];
        rt.log(&mod_disabled_log_line(&id, &codes, &reason));
        rt.disabled_codes.insert(id.clone(), codes);
        rt.disabled_reasons.insert(id, reason);
    }
}

fn drain_script_logs_and_diagnostics_locked(rt: &mut StageRuntime) {
    let Some(live) = rt.live.as_mut() else {
        return;
    };
    let diags = live.script_host.diagnostics_batch(live.script_diag_seq);
    live.script_diag_seq = diags.next;
    for diag in diags.entries {
        emit_log(
            &rt.mods_dir,
            rt.crashwatch.as_ref(),
            &script_diagnostic_log_line(&diag),
        );
    }

    let logs = live.script_host.logs_batch(live.script_log_cursor);
    live.script_log_cursor = logs.next;
    crate::runtime_log::note_dropped(diags.missed + logs.missed);
    for entry in logs.entries {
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
    use crate::selftest::{
        STANDIN_CALL_ID, STANDIN_DLL_OFFSET_ID, STANDIN_DLL_SIGNATURE_ID, STANDIN_OFFSET_ID,
        STANDIN_SIGNATURE_ID,
    };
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
        addr_dll: addressing
            .as_ref()
            .is_some_and(|a| a.id_defined(STANDIN_DLL_OFFSET_ID))
            .then(|| [STANDIN_DLL_OFFSET_ID, STANDIN_DLL_SIGNATURE_ID].map(&source)),
        addr_call_id: addressing.as_ref().is_some_and(|a| {
            use fablex_addrlib::Addressing as _;
            a.prototype(STANDIN_CALL_ID).is_some()
        }),
        proxy_boot_path: std::env::var("FABLEX_PROXY_BOOT").ok(),
        safety_codes: rt.safety.reasons.iter().map(|r| r.code.clone()).collect(),
        // Players' games never need this: it reads the ID table file again.
        build: if crate::selftest::SelfTestConfig::load(&rt.mods_dir).enabled {
            bench_build_facts(rt, addressing.as_deref())
        } else {
            crate::bench::BuildFacts::default()
        },
    }
}

/// The running program and its ID table, for the gameplay test reports.
fn bench_build_facts(
    rt: &StageRuntime,
    addressing: Option<&crate::addressing::AddressingHost>,
) -> crate::bench::BuildFacts {
    use fablex_addrlib::Addressing as _;
    let info = &rt.identity.info;
    let exe_sha256 = info.exe_sha256.clone().unwrap_or_default();
    let mut facts = crate::bench::BuildFacts {
        exe: current_exe_file_name(),
        steam_app_id: info.steam_app_id,
        // Zero unless the EXE is in a Steam library with an app manifest.
        steam_build_id: info.steam_build_id,
        ..Default::default()
    };
    if let Some((host, table)) = addressing.and_then(|a| Some((a, a.table()?))) {
        let build = table.builds.get(&exe_sha256);
        let active = table.ids.keys().filter(|id| !host.is_held(id));
        for id in active {
            facts.ids_total += 1;
            facts.ids_resolved += usize::from(host.is_resolved(id).is_ok());
        }
        facts.known_build = build.is_some();
        facts.table_digest = crate::addressing::file_sha256(host.table_path())
            .ok()
            .map(|hex| format!("sha256:{hex}"));
        facts.table_game = Some(table.game.clone());
    }
    facts.exe_sha256 = exe_sha256;
    facts
}

/// Feeds one tick to the gameplay tests and passes on what they ask for (runtime lock held).
fn bench_tick_locked(rt: &StageRuntime, tick_cost: Duration, lua_cost: Duration) {
    use fablex_addrlib::Addressing as _;
    use fablex_bridge_api::EngineBridge as _;
    let Some(live) = rt.live.as_ref() else {
        return;
    };
    let gameplay = rt.bridge.query_gameplay();
    let addressing = crate::addressing::active();
    let replaced = rt
        .resolved_mods
        .iter()
        .find(|m| m.mod_id == crate::bench::FILES_MOD_ID)
        .and_then(|m| m.mod_dir.as_deref())
        .map(crate::bench::replaced_files)
        .unwrap_or_default();
    let served = replaced
        .iter()
        .filter(|path| rt.bridge.vfs().hit_count(path) > 0)
        .count();
    let request = crate::bench::tick(&crate::bench::Tick {
        frame: rt.frames_ticked,
        presented: frame::frames_presented(),
        tick_cost,
        lua_cost,
        world_ready: rt.world_ready_count > 0,
        files_served: (!replaced.is_empty()).then_some((served, replaced.len())),
        supports: &|op| gameplay.is_some_and(|g| g.supports(op)),
        id_resolved: &|id| {
            addressing
                .as_ref()
                .is_some_and(|a| a.is_resolved(id).is_ok())
        },
        knows_item: &|item| {
            gameplay.is_some_and(|g| g.known_item_ids().iter().any(|known| known == item))
        },
        mod_active: &|id| {
            live.script_host.mod_status(id) == Some(fablex_script::ModVmStatus::Active)
        },
    });
    if let Some(request) = request {
        let bus = live.script_host.event_bus();
        let _ = bus.emit(crate::bench::RUN_TOPIC, &request.payload());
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
            // Two lines in colours the script looks for in a picture of the game window.
            ctx.commands.extend(
                forzatech_bridge::overlay_layout::SELFTEST_MARKS.map(|(line, _)| line.to_owned()),
            );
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
    if crate::selftest::watches_overlay() {
        let open: Vec<String> = rt
            .bridge
            .overlay_ui()
            .open_windows()
            .iter()
            .map(|w| w.spec.id.clone())
            .collect();
        crate::selftest::write_overlay_state(
            &rt.mods_dir,
            rt.frames_ticked,
            &open,
            rt.bridge.overlay_input_status(),
        );
    }
    crate::explorer_window::selftest_step(rt.frames_ticked);
    crate::integrity_canary::selftest_step(rt.frames_ticked);
    crate::hook_threads_selftest::selftest_step(
        crate::addressing::active().map(|a| a as Arc<dyn fablex_addrlib::Addressing>),
        &live.script_host,
        rt.frames_ticked,
    );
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
            max_wait_frames,
            starved,
            top_contributors,
        } => {
            let msg = if *starved {
                format!(
                    "Lua work saturated the shared frame budget (worst tick wait {max_wait_frames} frames); open Mod Profiler (F10) or console `perf` to inspect top contributors"
                )
            } else {
                "Lua work went over the shared frame budget; some mods ran a frame late".to_owned()
            };
            let top: Vec<serde_json::Value> = top_contributors
                .iter()
                .map(|(id, avg)| serde_json::json!({ "mod_id": id, "avg_ms": avg }))
                .collect();
            serde_json::json!({
                "code": "FX-W412",
                "level": "warn",
                "component": "fablex-frame",
                "message": msg,
                "frames_over": frames_over,
                "deferred_runs": deferred_runs,
                "budget_ms": budget_ms,
                "max_wait_frames": max_wait_frames,
                "starved": starved,
                "top_contributors": top,
            })
        }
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
    if let Some(ref rb) = live.recording_bridge {
        rb.record_lifecycle("on_world_ready");
    }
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
mod codecs;
mod cosave;
use codecs::*;
pub use codecs::{DataCodec, DataCodecRegistry};
use cosave::*;
pub use cosave::{
    notify_game_loaded, notify_game_saved, notify_game_saving, reconcile_pending_cosaves,
    TOPIC_GAME_LOADED, TOPIC_GAME_SAVING,
};
#[cfg(test)]
pub(crate) use cosave::{
    SaveWork, AFTER_PENDING_SYNC, BEFORE_BODY_RETRY, DURING_SAVE_HASH, FAILED_BODY_READS,
    FAIL_BACKUPS, FAIL_NEXT_BACKUP_LINK, HASH_DELAY, SAVE_WORK,
};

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
        let had_live = rt.live.is_some();
        if let Some(mut live) = rt.live.take() {
            match live.live_link.take() {
                // The process is ending, and its other threads may be gone already.
                Some(link) if rt.exited => std::mem::forget(link),
                link => drop(link),
            }
            if !rt.exited {
                if let Some(ref rb) = live.recording_bridge {
                    rb.record_lifecycle("on_shutdown");
                }
                live.native_plugins.bind_current_thread();
                live.script_host.game_closing();
            }
            live.script_host.flush_config_writes();
            let diags = live.script_host.diagnostics_batch(live.script_diag_seq);
            for diag in diags.entries {
                emit_log(
                    &rt.mods_dir,
                    rt.crashwatch.as_ref(),
                    &script_diagnostic_log_line(&diag),
                );
            }
            let logs = live.script_host.logs_batch(live.script_log_cursor);
            crate::runtime_log::note_dropped(diags.missed + logs.missed);
            for entry in logs.entries {
                crate::runtime_log::enqueue_mod_log(
                    "lua",
                    &entry.mod_id,
                    entry.level,
                    &entry.message,
                );
            }
            if let Some(ref writer) = live.flight_writer {
                writer.shutdown();
            }
            live.native_plugins.unload_all();
        }
        if had_live && rt.frames_ticked > 0 && !rt.exited {
            let mut strikes = crate::asset_breaker::AssetStrikes::load(&rt.mods_dir);
            if !strikes.files.is_empty() {
                strikes.record_clean_session();
                let _ = strikes.save(&rt.mods_dir);
            }
            if !rt.boot_health_cleared
                && rt.boot_loop_guarded
                && rt.effective_safe_mode == BootSafeMode::NoMods
            {
                crate::boot_state::mark_boot_healthy(&rt.mods_dir);
            }
        }
        if rt.flags.recon_enabled && !rt.exited {
            rt.bridge.recon().flush_vfs_events();
            let _ = rt.bridge.recon().write_report_json();
        }
        if rt.boot_cfg.uses_databases() {
            report_databases(&rt);
            crate::game_db::stop(&*crate::addressing::platform_backend_for(
                crate::core_runtime::active(),
            ));
        }
        // Unpatch every hook, Lua ones included, so the next boot in this process sees
        // the original prologues and the signatures still match.
        crate::addressing::deactivate();
        if let Some(tx) = rt.transaction_log.take() {
            tx.undo();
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
        Ok(()) => {
            // Nobody is there to close a message during the self-test.
            if !crate::selftest::is_active() {
                crate::player_message::show_waiting();
            }
            FablexStatus::Ok.as_i32()
        }
        Err(err) => {
            if in_refused_helper() {
                return FablexStatus::ErrNotFound.as_i32();
            }
            error!("{err}");
            crate::player_message::show_waiting();
            FablexStatus::ErrInternal.as_i32()
        }
    })
}

/// `true` when FableExt stays off because this program is a helper, not the game. The proxy
/// writes the returned status to `proxy_boot.txt`, and the doctor skips that line instead of
/// calling it a failed start.
fn in_refused_helper() -> bool {
    let exe = current_exe_file_name();
    crate::boot::is_helper_exe(&exe)
        && exe_allowed(&exe, &BootConfig::load(&resolve_mods_dir(None))).is_err()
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

#[cfg(test)]
mod table_gameplay_tests {
    use super::*;
    use crate::addressing::{platform_backend, AddressingHost};
    use fablex_addrlib::{MockWorld, PeImage, ResolveOptions};

    fn addressing(table: fablex_addrlib::IdTable) -> (Arc<MockWorld>, Arc<AddressingHost>) {
        let world = Arc::new(MockWorld::new(0x40, 0x28));
        let mapped = world.image_mapped();
        let image = PeImage::from_mapped(&mapped, world.load_base()).unwrap();
        let resolution =
            fablex_addrlib::resolve(&table, "mock", &image, &ResolveOptions::default());
        let host = AddressingHost::from_parts(
            Some(resolution),
            world.load_base(),
            fablex_bridge_api::GameBuildInfo::default(),
            platform_backend(),
        )
        .with_table(table)
        .with_memory(Arc::clone(&world) as Arc<dyn fablex_bridge_api::MemoryAccess>);
        (world, Arc::new(host))
    }

    /// The whole point of recipes: the bridge used in the real game has no gameplay code,
    /// and a table alone makes the Lua functions work.
    #[test]
    fn a_table_alone_turns_on_lua_gameplay_functions() {
        let (_world, addressing) = addressing(MockWorld::table());
        let bridge = Arc::new(ForzaTechBridge::new(BridgeConfig::default()));
        assert!(bridge.query_gameplay().is_none());
        let lines = install_table_gameplay(&bridge, &addressing);
        assert!(lines[0].contains("player.set_health"), "{lines:?}");
        assert_eq!(lines.len(), 1, "{lines:?}");

        let host = ScriptHost::new(ScriptHostOptions {
            engine_bridge: Arc::clone(&bridge) as Arc<dyn EngineBridge>,
            multiplexer: Arc::new(fablex_scene::CallbackMultiplexer::new()),
            cosave: Arc::new(Mutex::new(CoSaveStore::new())),
            config_override_dir: None,
        });
        host.load_inline_mod("cheats", "scripts/main.lua", "", None, None)
            .unwrap();
        let out = host
            .exec_in_mod(
                "cheats",
                "t.lua",
                r#"
                local p, i = fablex.player, fablex.inventory
                assert(p.is_available("set_health") and not p.is_available("set_god_mode"))
                assert(i.is_available() and not fablex.stats.is_available())
                p.set_max_health(500)
                return { p.set_health(900), p.get_health(), i.add_item("fable:gold", 50),
                         i.remove_item("fable:gold", 9999), i.known_items()[1] }
                "#,
            )
            .unwrap();
        assert_eq!(
            out,
            serde_json::json!([500.0, 500.0, 300, 300, "fable:gold"])
        );
        // The values are in the game's memory, not in a copy.
        let health = fablex_addrlib::read_field(
            addressing.as_ref(),
            fablex_addrlib::mockworld::PLAYER_ADDRESS,
            "character.health",
        );
        assert_eq!(health, Ok(fablex_bridge_api::FieldValue::Float(500.0)));
    }

    #[test]
    fn a_table_alone_turns_on_the_game_actions_it_covers() {
        let (_world, addressing) = addressing(MockWorld::table());
        let bridge = Arc::new(ForzaTechBridge::new(BridgeConfig::default()));
        assert!(bridge.query_actuators().is_none() && bridge.capabilities().is_empty());
        install_table_gameplay(&bridge, &addressing);

        // As in the real runtime, the script host sees the bridge through the flight recorder.
        let recorder = Arc::new(fablex_bridge_api::MemoryRecordSink::new());
        let host = ScriptHost::new(ScriptHostOptions {
            engine_bridge: Arc::new(fablex_bridge_api::RecordingBridge::new(
                Arc::clone(&bridge),
                recorder as Arc<dyn fablex_bridge_api::RecordSink>,
            )),
            multiplexer: Arc::new(fablex_scene::CallbackMultiplexer::new()),
            cosave: Arc::new(Mutex::new(CoSaveStore::new())),
            config_override_dir: None,
        });
        host.load_inline_mod("shop", "scripts/main.lua", "", None, None)
            .unwrap();
        let out = host
            .exec_in_mod(
                "shop",
                "t.lua",
                r#"
                local act, start = fablex.act, fablex.inventory.get_count("fable:gold")
                assert(fablex.has("actuator.adjust_gold") and fablex.has("actuator.spawn_item"))
                -- The table maps no stats, so that action stays off.
                assert(not fablex.has("actuator.modify_stat"))
                assert(act.modify_stat("fable:strength", 5).status == "unavailable")
                local add = act.adjust_gold(20000, "shop:sale")
                local take = act.adjust_gold(-1000000, "shop:rent")
                local all = act.adjust_gold(-999999, "shop:rent")
                local item = act.spawn_item("fable:gold", 7)
                local other = act.spawn_item("shop:blade", 1)
                return { add.result.applied, add.result.balance - start, take.status,
                         all.result.applied + start, all.result.balance, item.result.total,
                         fablex.inventory.get_count("fable:gold"), other.status, other.reason }
                "#,
            )
            .unwrap();
        assert_eq!(
            out,
            serde_json::json!([
                20000,
                20000,
                "refused",
                -20000,
                0,
                7,
                7,
                "refused",
                "isolation"
            ])
        );
    }

    #[test]
    fn a_table_alone_turns_on_residents() {
        // The mock world has no list of residents, so its one character is a list of one.
        let mut table = MockWorld::table();
        table.records = serde_json::from_value(serde_json::json!({ "residents": {
            "list": { "kind": "linked", "object": ["world.player_singleton"],
                      "first": "player.inventory", "next": "resident.next" },
            "id": "inventory.count",
            "fields": { "possessions": { "field": "inventory.count" } }
        }}))
        .unwrap();
        // Nothing resolves `resident.next` yet: the kind stays off and the log says why.
        let (_world, host) = addressing(table.clone());
        let bridge = ForzaTechBridge::new(BridgeConfig::default());
        let lines = install_table_records(&bridge, &host);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("resident.next"), "{lines:?}");
        assert!(bridge.query_records().is_none());

        // The inventory's own second word is zero, which ends the list after one.
        let mut next = table.ids["player.inventory"].clone();
        next.signatures = table.ids["inventory.count"].signatures.clone();
        table.ids.insert("resident.next".to_owned(), next);
        let (_world, host) = addressing(table);
        let bridge = Arc::new(ForzaTechBridge::new(BridgeConfig::default()));
        let lines = install_table_records(&bridge, &host);
        assert_eq!(
            lines,
            ["residents can be read on this build, with: possessions"]
        );
        assert!(bridge.query_records().is_some());
    }

    #[test]
    fn a_table_without_recipes_changes_nothing() {
        let mut table = MockWorld::table();
        table.gameplay = Default::default();
        let (_world, addressing) = addressing(table);
        let bridge = ForzaTechBridge::new(BridgeConfig::default());
        assert!(install_table_gameplay(&bridge, &addressing).is_empty());
        assert!(install_table_records(&bridge, &addressing).is_empty());
        assert!(bridge.query_records().is_none());
        assert!(bridge.query_actuators().is_none() && bridge.capabilities().is_empty());
        assert!(bridge.query_gameplay().is_none());
    }

    #[test]
    fn calls_are_checked_before_any_code_runs() {
        use fablex_addrlib::{Addressing, HookArgValue};
        let (_world, host) = addressing(MockWorld::table());
        let call = |id: &str, args: &[HookArgValue]| host.call_function("m", id, args);
        let why = |r: Result<HookArgValue, String>| r.unwrap_err();
        assert!(why(call("nope.nope", &[])).contains("not defined"));
        assert!(why(call("character.health", &[])).contains("field offset"));
        assert!(why(call("world.player_singleton", &[])).contains("no `prototype`"));
        assert!(why(call("character.apply_damage", &[])).contains("takes 2"));
        let swapped = [HookArgValue::F32(1.0), HookArgValue::Ptr(1)];
        assert!(why(call("character.apply_damage", &swapped)).contains("argument 1"));
    }
}
