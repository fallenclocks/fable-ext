//! Cross-platform `ForzaTechBridge` implementing `EngineBridge`, `FableRpgBridge`,
//! `ArcSwap` callback multiplexing, USVFS-safe VFS overrides, and Recon Mode.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use fablex_bridge_api::{
    BridgeError, BridgeResult, BytePattern, CallbackFn, CallbackHandle, EngineBridge,
    FableCharacterBridge, FableCombatBridge, FableEconomyBridge, FableNpcSocialBridge,
    FableRpgBridge, FableUiBridge, FableWorldBridge, GameBuildInfo, HookContext, HookControl,
    HookPoint, MockEngineBridge, OverrideHandle, OverrideSource, VPath,
};

use crate::config::{emit_safe_mode_fx_e310, BridgeConfig};
use crate::multiplexer::HookMultiplexer;
use crate::recon::ReconLogger;
use crate::vfs::VfsOverrideTable;

#[cfg(all(windows, target_arch = "x86_64"))]
use crate::win32::WindowsRuntime;

/// Live ForzaTech runtime bridge implementing [`EngineBridge`] and [`FableRpgBridge`].
///
/// On Windows x64, [`Self::new`] installs `minhook` detours (`CreateFileW` guarded by `TL_IN_HOOK`,
/// DXGI/DX12 swapchain & `DIRECT`-only command queue hooks, dynamically resolved `XInputGetState`)
/// and binds live PE memory signature scanning + DX12 ImGui overlay rendering.
/// On non-Windows hosts (or in headless tests), all bridge invariants, `ArcSwap` chains,
/// VFS path resolution, Recon logging, and safe-mode `FX-E310` semantics remain 100% testable.
#[derive(Debug)]
pub struct ForzaTechBridge {
    config: BridgeConfig,
    inner: Arc<MockEngineBridge>,
    vfs: Arc<VfsOverrideTable>,
    recon: Arc<ReconLogger>,
    multiplexers: Mutex<HashMap<HookPoint, Arc<HookMultiplexer<CallbackFn>>>>,
    next_callback_id: AtomicU64,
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
        let vfs = Arc::new(VfsOverrideTable::new(cache_dir));
        let recon = Arc::new(ReconLogger::new(
            config.recon_enabled,
            config.mods_dir.as_deref(),
        ));

        if config.overlay_safe_mode {
            emit_safe_mode_fx_e310(config.mods_dir.as_deref(), "ui.overlay_enabled is false");
        }

        let inner = Arc::new(
            MockEngineBridge::new()
                .with_build_info(config.build_info.clone())
                .with_overlay_enabled(config.overlay_enabled)
                .with_all_mock_domains(),
        );

        #[cfg(all(windows, target_arch = "x86_64"))]
        let win32 = Some(WindowsRuntime::initialize(
            &config,
            Arc::clone(&vfs),
            Arc::clone(&recon),
            &inner,
        ));

        Self {
            config,
            inner,
            vfs,
            recon,
            multiplexers: Mutex::new(HashMap::new()),
            next_callback_id: AtomicU64::new(1),
            #[cfg(all(windows, target_arch = "x86_64"))]
            win32,
        }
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

    /// Pre-registers a synthetic signature address (delegated to underlying registry for testing).
    pub fn register_signature(&self, pattern: BytePattern, addr: usize) {
        self.inner.register_signature(pattern, addr);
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
    fn build_info(&self) -> GameBuildInfo {
        #[cfg(all(windows, target_arch = "x86_64"))]
        if let Some(ref rt) = self.win32 {
            return rt.probe_build_info();
        }
        self.inner.build_info()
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

    fn resolve_signature(&self, pattern: &BytePattern) -> BridgeResult<usize> {
        if let Ok(addr) = self.inner.resolve_signature(pattern) {
            self.recon.record_signature(format!(
                "cached signature len={} -> 0x{addr:X}",
                pattern.len()
            ));
            return Ok(addr);
        }

        #[cfg(all(windows, target_arch = "x86_64"))]
        if let Some(ref rt) = self.win32 {
            if let Some(addr) = rt.scan_signature(pattern) {
                return Ok(addr);
            }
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

    fn query_rpg_domain(&self) -> Option<&dyn FableRpgBridge> {
        Some(self)
    }
}

impl FableRpgBridge for ForzaTechBridge {
    fn character(&self) -> Option<&dyn FableCharacterBridge> {
        self.inner.character()
    }

    fn ui(&self) -> Option<&dyn FableUiBridge> {
        self.inner.ui()
    }

    fn economy(&self) -> Option<&dyn FableEconomyBridge> {
        self.inner.economy()
    }

    fn npc_social(&self) -> Option<&dyn FableNpcSocialBridge> {
        self.inner.npc_social()
    }

    fn combat(&self) -> Option<&dyn FableCombatBridge> {
        self.inner.combat()
    }

    fn world(&self) -> Option<&dyn FableWorldBridge> {
        self.inner.world()
    }
}
