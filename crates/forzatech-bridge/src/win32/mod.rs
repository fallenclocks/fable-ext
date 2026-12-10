//! Windows x64 runtime module coordinator for `forzatech-bridge`.

pub(crate) mod dx12_overlay;
pub(crate) mod hooks;
pub(crate) mod input;
pub(crate) mod signatures;

use std::sync::Arc;

use fablex_bridge_api::{BridgeResult, BytePattern, GameBuildInfo, MockEngineBridge};

use crate::config::BridgeConfig;
use crate::recon::ReconLogger;
use crate::vfs::VfsOverrideTable;

/// Windows runtime state attached to [`crate::ForzaTechBridge`].
#[derive(Debug)]
pub(crate) struct WindowsRuntime {
    pub recon: Arc<ReconLogger>,
    pub streamline_detected: bool,
}

impl WindowsRuntime {
    pub fn initialize(
        config: &BridgeConfig,
        vfs: Arc<VfsOverrideTable>,
        recon: Arc<ReconLogger>,
        inner: &Arc<MockEngineBridge>,
    ) -> Self {
        let (_modules, mut streamline_detected) = signatures::scan_loaded_modules(&recon);
        if config.recon_enabled {
            signatures::scan_main_module_imports(&recon);
            if recon.snapshot_report().streamline_detected {
                streamline_detected = true;
            }
        }
        dx12_overlay::set_overlay_enabled(config.overlay_enabled);
        let weak_inner = Arc::downgrade(inner);
        dx12_overlay::set_ui_pump(Arc::new(move |ctx| {
            if let Some(strong) = weak_inner.upgrade() {
                let ui = strong.mock_ui();
                let titles = ui.panel_titles();
                ui.render_frame(ctx);
                let capture = fablex_bridge_api::FableUiBridge::input_capture(ui);
                (titles, capture)
            } else {
                Default::default()
            }
        }));
        let install_dx12 =
            config.dx12_hooks_enabled && (config.overlay_enabled || config.recon_enabled);
        if config.vfs_hooks_enabled || config.dx12_hooks_enabled {
            hooks::install_hooks_once(vfs, recon.clone(), config.vfs_hooks_enabled, install_dx12);
        }
        Self {
            recon,
            streamline_detected,
        }
    }

    pub fn scan_signature(&self, pattern: &BytePattern) -> BridgeResult<usize> {
        let hit = signatures::scan_main_module_signature(pattern);
        let outcome = match &hit {
            Ok(addr) => format!("hit=0x{addr:X}"),
            Err(err) => err.to_string(),
        };
        self.recon
            .record_signature(format!("scan len={} {outcome}", pattern.len()));
        hit
    }

    pub fn probe_build_info(&self) -> GameBuildInfo {
        signatures::probe_host_build_info()
    }

    #[must_use]
    pub fn hooks_active(&self) -> bool {
        hooks::hooks_installed()
    }

    pub fn shutdown(&self) {
        self.recon.flush_vfs_events();
        input::detach_hwnd();
    }
}
