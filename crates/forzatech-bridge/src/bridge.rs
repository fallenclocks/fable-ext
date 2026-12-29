//! Cross-platform `ForzaTechBridge` implementing `EngineBridge`, `FableRpgBridge`,
//! `ArcSwap` callback multiplexing, USVFS-safe VFS overrides, and Recon Mode.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use fablex_bridge_api::{
    execute_gameplay_actuator, gameplay_actuators, ActuatorBridge, ActuatorKind, BridgeError,
    BridgeResult, BytePattern, CallbackFn, CallbackHandle, CapabilitySet, EngineBridge,
    FableRpgBridge, FableUiBridge, GameBuildInfo, GameplayBridge, HookContext, HookControl,
    HookPoint, OverlayUiRegistry, OverrideHandle, OverrideSource, VPath, WorldRecords,
};

use crate::config::{emit_safe_mode_fx_e310, BridgeConfig};
use crate::game_folder::GameFolders;
use crate::multiplexer::HookMultiplexer;
use crate::recon::ReconLogger;
use crate::vfs::VfsOverrideTable;

#[cfg(all(windows, target_arch = "x86_64"))]
use crate::win32::WindowsRuntime;

/// The gameplay functions given to [`ForzaTechBridge::install_gameplay`].
struct InstalledGameplay(Box<dyn GameplayBridge>);

/// The reader given to [`ForzaTechBridge::install_records`].
struct InstalledRecords(Box<dyn WorldRecords>);

impl std::fmt::Debug for InstalledRecords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("InstalledRecords")
    }
}

impl std::fmt::Debug for InstalledGameplay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("InstalledGameplay")
    }
}

/// Live ForzaTech runtime bridge implementing [`EngineBridge`] and [`FableRpgBridge`].
///
/// On Windows x64, [`Self::new`] installs `minhook` detours (`CreateFileW` guarded by `TL_IN_HOOK`,
/// DXGI/DX12 swapchain & `DIRECT`-only command queue hooks, dynamically resolved `XInputGetState`)
/// and binds live PE memory signature scanning + DX12 ImGui overlay rendering.
/// On non-Windows hosts (or in headless tests), all bridge invariants, `ArcSwap` chains,
/// VFS path resolution, Recon logging, and safe-mode `FX-E310` semantics remain testable.
///
/// This bridge never wraps `MockEngineBridge`. Game-side RPG domains (character, economy,
/// combat, ...) report unavailable until they are implemented and verified against a real
/// build; only the host-owned overlay UI registry is exposed. Gameplay functions are
/// available when the ID table has recipes for them ([`ForzaTechBridge::install_gameplay`]).
#[derive(Debug)]
pub struct ForzaTechBridge {
    config: BridgeConfig,
    build_info: GameBuildInfo,
    signature_cache: RwLock<HashMap<BytePattern, usize>>,
    ui: Arc<OverlayUiRegistry>,
    vfs: Arc<VfsOverrideTable>,
    recon: Arc<ReconLogger>,
    multiplexers: Mutex<HashMap<HookPoint, Arc<HookMultiplexer<CallbackFn>>>>,
    next_callback_id: AtomicU64,
    /// Set once per bridge, when the ID table has gameplay recipes that work on this build.
    gameplay: std::sync::OnceLock<InstalledGameplay>,
    records: std::sync::OnceLock<InstalledRecords>,
    /// Seams the ID table feeds on this build, such as `economy.price`.
    fed_seams: std::sync::OnceLock<Vec<&'static str>>,
    #[cfg(all(windows, target_arch = "x86_64"))]
    win32: Option<WindowsRuntime>,
}

impl ForzaTechBridge {
    /// Constructs a new [`ForzaTechBridge`] using `config` and initializes runtime hooks on Windows x64.
    #[must_use]
    pub fn new(config: BridgeConfig) -> Self {
        let cache_dir = config
            .mods_dir
            .as_ref()
            .map(|d| d.join("_runtime").join("cache").join("vfs_mem"));
        let game = GameFolders::for_game(
            std::env::current_exe().ok().as_deref(),
            config.mods_dir.as_deref(),
        );
        let vfs = Arc::new(VfsOverrideTable::new(cache_dir).within(game));
        let recon = Arc::new(ReconLogger::new(
            config.recon_enabled,
            config.mods_dir.as_deref(),
        ));

        if config.overlay_safe_mode {
            emit_safe_mode_fx_e310(
                config.mods_dir.as_deref(),
                "safe mode, ui.overlay_enabled = false, or the last starts did not finish",
            );
        }

        let ui = Arc::new(OverlayUiRegistry::default());
        ui.set_overlay_enabled(config.overlay_enabled);

        #[cfg(all(windows, target_arch = "x86_64"))]
        let win32 = Some(WindowsRuntime::initialize(
            &config,
            Arc::clone(&vfs),
            Arc::clone(&recon),
            &ui,
        ));

        let build_info = config.build_info.clone();

        Self {
            config,
            build_info,
            signature_cache: RwLock::new(HashMap::new()),
            ui,
            vfs,
            recon,
            multiplexers: Mutex::new(HashMap::new()),
            next_callback_id: AtomicU64::new(1),
            gameplay: std::sync::OnceLock::new(),
            records: std::sync::OnceLock::new(),
            fed_seams: std::sync::OnceLock::new(),
            #[cfg(all(windows, target_arch = "x86_64"))]
            win32,
        }
    }

    /// Installs the gameplay functions this build has, so [`EngineBridge::query_gameplay`]
    /// returns them. They come from the ID table, which is read after the bridge exists.
    /// Returns `false`, changing nothing, when they were already installed.
    pub fn install_gameplay(&self, gameplay: Box<dyn GameplayBridge>) -> bool {
        self.gameplay.set(InstalledGameplay(gameplay)).is_ok()
    }

    /// Installs the reader of residents and settlements, like [`Self::install_gameplay`].
    pub fn install_records(&self, records: Box<dyn WorldRecords>) -> bool {
        self.records.set(InstalledRecords(records)).is_ok()
    }

    /// Says which value pipeline seams get values from the game on this build, so that each
    /// is reported as the capability `pipeline.<seam>`. Works like [`Self::install_gameplay`].
    pub fn install_fed_seams(&self, seams: Vec<&'static str>) -> bool {
        self.fed_seams.set(seams).is_ok()
    }

    /// Returns the active [`BridgeConfig`].
    #[must_use]
    pub fn config(&self) -> &BridgeConfig {
        &self.config
    }

    /// Returns the shared USVFS-safe [`VfsOverrideTable`].
    #[must_use]
    pub fn vfs(&self) -> &Arc<VfsOverrideTable> {
        &self.vfs
    }

    /// Returns the shared [`ReconLogger`].
    #[must_use]
    pub fn recon(&self) -> &Arc<ReconLogger> {
        &self.recon
    }

    /// Returns the host-owned overlay UI registry (panels, keybinds, menu listeners).
    #[must_use]
    pub fn overlay_ui(&self) -> &Arc<OverlayUiRegistry> {
        &self.ui
    }

    /// Seeds the resolved-signature cache with a known address (used by the address library
    /// when it already has a verified offset for this build, and by tests).
    pub fn register_signature(&self, pattern: BytePattern, addr: usize) {
        self.signature_cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(pattern, addr);
    }

    /// Dispatches `hook_point` through the lock-free `ArcSwap` multiplexer in ascending `(priority, seq)` order.
    pub fn dispatch_hook(&self, hook_point: HookPoint, ctx: &mut HookContext) -> HookControl {
        let mux_opt = {
            let guard = self.multiplexers.lock().unwrap_or_else(|e| e.into_inner());
            guard.get(&hook_point).cloned()
        };
        let Some(mux) = mux_opt else {
            return HookControl::Continue;
        };
        let snapshot = mux.snapshot();
        for entry in snapshot.iter() {
            match (entry.callback)(ctx) {
                HookControl::Continue => {}
                HookControl::StopPropagation => return HookControl::StopPropagation,
                HookControl::Cancel => {
                    ctx.cancelled = true;
                    return HookControl::Cancel;
                }
            }
        }
        HookControl::Continue
    }

    /// Returns `true` if Windows x64 runtime hooks are currently active.
    #[must_use]
    pub fn runtime_hooks_active(&self) -> bool {
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            self.win32
                .as_ref()
                .is_some_and(WindowsRuntime::hooks_active)
        }
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        {
            false
        }
    }

    /// Overlay input status: whether the game window is subclassed (toggle keys work), the
    /// input currently kept from the game, and whether the user32 input hooks are in place.
    #[must_use]
    pub fn overlay_input_status(&self) -> OverlayInputStatus {
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            crate::win32::input::status()
        }
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        {
            OverlayInputStatus::default()
        }
    }

    /// Returns `true` if NVIDIA Streamline (`sl.interposer.dll`) was detected in process memory.
    #[must_use]
    pub fn streamline_detected(&self) -> bool {
        #[cfg(all(windows, target_arch = "x86_64"))]
        if let Some(ref rt) = self.win32 {
            return rt.streamline_detected;
        }
        self.recon.snapshot_report().streamline_detected
    }

    /// Shuts down active window subclasses or overlay resources cleanly and exports `recon_report.json`
    /// when Recon Mode is enabled.
    pub fn shutdown(&self) {
        #[cfg(all(windows, target_arch = "x86_64"))]
        if let Some(ref rt) = self.win32 {
            rt.shutdown();
        }
        let _ = self.recon.write_report_json();
    }
}

impl EngineBridge for ForzaTechBridge {
    /// Returns the identity probed at Stage 0 (see [`crate::build_id`]) and passed in through
    /// [`BridgeConfig::build_info`].
    fn build_info(&self) -> GameBuildInfo {
        self.build_info.clone()
    }

    fn mount_virtual_override(
        &self,
        vpath: &VPath,
        source: OverrideSource,
    ) -> BridgeResult<OverrideHandle> {
        let handle = self.vfs.mount(vpath, &source)?;
        self.recon
            .record_vfs(format!("mounted override {} -> {:?}", vpath, handle));
        Ok(handle)
    }

    fn unmount_virtual_override(&self, handle: OverrideHandle) -> BridgeResult<()> {
        self.vfs.unmount(handle)
    }

    fn mount_virtual_overrides(
        &self,
        mounts: Vec<(VPath, OverrideSource)>,
    ) -> BridgeResult<Vec<OverrideHandle>> {
        let handles = self
            .vfs
            .mount_many(mounts.iter().map(|(vpath, source)| (vpath, source)))?;
        self.recon.record_vfs(format!(
            "mounted {} overrides in one batch ({} distinct paths now mounted)",
            handles.len(),
            self.vfs.mounted_vpath_count()
        ));
        Ok(handles)
    }

    fn unmount_virtual_overrides(&self, handles: &[OverrideHandle]) -> BridgeResult<()> {
        self.vfs.unmount_many(handles)
    }

    fn resolve_signature(&self, pattern: &BytePattern) -> BridgeResult<usize> {
        let cached = self
            .signature_cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(pattern)
            .copied();
        if let Some(addr) = cached {
            self.recon.record_signature(format!(
                "cached signature len={} -> 0x{addr:X}",
                pattern.len()
            ));
            return Ok(addr);
        }

        #[cfg(all(windows, target_arch = "x86_64"))]
        if let Some(ref rt) = self.win32 {
            let addr = rt.scan_signature(pattern)?;
            self.register_signature(pattern.clone(), addr);
            return Ok(addr);
        }

        Err(BridgeError::SignatureUnresolved {
            pattern: format!("len={}", pattern.len()),
        })
    }

    fn register_callback(
        &self,
        hook_point: HookPoint,
        priority: i32,
        cb: CallbackFn,
    ) -> BridgeResult<CallbackHandle> {
        let mux = {
            let mut guard = self.multiplexers.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .entry(hook_point)
                .or_insert_with(|| Arc::new(HookMultiplexer::new()))
                .clone()
        };
        let handle = CallbackHandle(self.next_callback_id.fetch_add(1, Ordering::Relaxed));
        mux.register_with_handle(handle, priority, cb);
        Ok(handle)
    }

    fn unregister_callback(&self, handle: CallbackHandle) -> BridgeResult<()> {
        let all_muxes: Vec<Arc<HookMultiplexer<CallbackFn>>> = {
            let guard = self.multiplexers.lock().unwrap_or_else(|e| e.into_inner());
            guard.values().cloned().collect()
        };
        for mux in all_muxes {
            if mux.unregister(handle) {
                return Ok(());
            }
        }
        Err(BridgeError::UnknownHandle {
            kind: "CallbackHandle",
            handle: handle.raw(),
        })
    }

    fn query_gameplay(&self) -> Option<&dyn GameplayBridge> {
        self.gameplay.get().map(|g| g.0.as_ref())
    }

    fn query_records(&self) -> Option<&dyn WorldRecords> {
        self.records.get().map(|r| r.0.as_ref())
    }

    fn query_rpg_domain(&self) -> Option<&dyn FableRpgBridge> {
        Some(self)
    }

    /// One `actuator.<name>` flag for each actuator the installed gameplay functions carry
    /// out, and one `pipeline.<seam>` flag for each seam that gets values from the game.
    fn capabilities(&self) -> CapabilitySet {
        let mut caps: CapabilitySet = self
            .supported_actuators()
            .into_iter()
            .map(ActuatorKind::capability_name)
            .collect();
        for seam in self.fed_seams.get().into_iter().flatten() {
            caps.insert(format!("pipeline.{seam}"));
        }
        caps
    }

    fn query_actuators(&self) -> Option<&dyn ActuatorBridge> {
        self.query_gameplay().map(|_| self as &dyn ActuatorBridge)
    }
}

/// Game actions built from the installed gameplay functions, so a new ID table turns them on.
impl ActuatorBridge for ForzaTechBridge {
    fn supported_actuators(&self) -> Vec<ActuatorKind> {
        self.query_gameplay()
            .map(gameplay_actuators)
            .unwrap_or_default()
    }

    fn execute_actuator(
        &self,
        _mod_id: &str,
        kind: ActuatorKind,
        args: &serde_json::Value,
    ) -> BridgeResult<serde_json::Value> {
        let gameplay = self
            .query_gameplay()
            .ok_or_else(|| BridgeError::GameplayUnavailable {
                feature: kind.capability_name(),
                reason: "no gameplay functions are mapped on this build".to_owned(),
            })?;
        execute_gameplay_actuator(gameplay, kind, args)
    }
}

/// Overlay input layer status, for diagnostics and the self-test.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct OverlayInputStatus {
    /// The game window's procedure is subclassed: toggle keys and typing reach the overlay.
    pub window_attached: bool,
    /// Input currently kept from the game.
    pub capture: fablex_bridge_api::InputCaptureState,
    /// `GetRawInputData`/`GetRawInputBuffer` are hooked (raw input is neutralised, not dropped).
    pub raw_input_hooked: bool,
    /// `ClipCursor`/`SetCursorPos`/`GetCursorPos` are hooked.
    pub cursor_hooked: bool,
    /// Keyboard/mouse raw-input registrations switched to legacy messages right now.
    pub legacy_messages_forced: usize,
    /// Overlay frames submitted with at least one interactive window drawn.
    pub window_frames_drawn: u64,
    /// Key presses the game could see so far.
    pub keys_to_game: u64,
    /// Mouse movements, presses and wheel turns the game could see so far.
    pub mouse_to_game: u64,
}

/// Only the host-owned overlay UI is exposed. The game-side domains keep the trait's default
/// `None` until each is implemented against the real game and verified (see issue #12).
impl FableRpgBridge for ForzaTechBridge {
    fn ui(&self) -> Option<&dyn FableUiBridge> {
        Some(&*self.ui as &dyn FableUiBridge)
    }
}
