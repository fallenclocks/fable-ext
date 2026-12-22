//! Windows x64 runtime module coordinator for `forzatech-bridge`.

pub(crate) mod clipboard;
pub(crate) mod dx12_overlay;
pub(crate) mod hooks;
pub(crate) mod input;
pub(crate) mod sh_io;
pub(crate) mod signatures;
mod unwatched_files;

use std::sync::Arc;

use fablex_bridge_api::{BridgeResult, BytePattern, OverlayUiRegistry};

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
        ui: &Arc<OverlayUiRegistry>,
    ) -> Self {
        let (_modules, mut streamline_detected) = signatures::scan_loaded_modules(&recon);
        if config.recon_enabled {
            signatures::scan_main_module_imports(&recon);
            if recon.snapshot_report().streamline_detected {
                streamline_detected = true;
            }
        }
        dx12_overlay::set_overlay_enabled(config.overlay_enabled);
        dx12_overlay::set_font_config(config.overlay_fonts.clone());
        dx12_overlay::set_ui_config(config.overlay_ui.clone());
        dx12_overlay::set_mods_dir(config.mods_dir.clone());
        input::set_gamepad_menu_chord(&config.overlay_ui.gamepad_menu_chord);
        input::set_ui_registry(ui);
        dx12_overlay::set_ui_registry(ui);
        let weak_ui = Arc::downgrade(ui);
        dx12_overlay::set_ui_pump(Arc::new(move |ctx| {
            if let Some(ui) = weak_ui.upgrade() {
                let titles = ui.render_frame_active_titles(ctx);
                (titles, ui.effective_capture())
            } else {
                Default::default()
            }
        }));
        // Present is always hooked when DX12 hooks are on: it drives the runtime tick and
        // Stage 1 boot even with the overlay and recon off. The rest of the swapchain/queue
        // detours and XInput are only for the overlay and recon, so safe mode (FX-E310)
        // leaves them out and keeps the hook surface to Present/Present1.
        let dx12 = if !config.dx12_hooks_enabled {
            hooks::Dx12Hooks::None
        } else if config.overlay_enabled || config.recon_enabled {
            hooks::Dx12Hooks::Full
        } else {
            hooks::Dx12Hooks::PresentOnly
        };
        if config.vfs_hooks_enabled || config.dx12_hooks_enabled {
            if config.sledgehammer_io {
                // `[core] runtime = "sledgehammer"`: same handlers, Sledgehammer's detours.
                sh_io::install_once(vfs.clone(), recon.clone(), config.vfs_hooks_enabled, dx12);
            } else {
                hooks::install_hooks_once(
                    vfs.clone(),
                    recon.clone(),
                    config.vfs_hooks_enabled,
                    dx12,
                );
            }
            unwatched_files::install_once(&recon, &vfs);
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

    #[must_use]
    pub fn hooks_active(&self) -> bool {
        hooks::hooks_installed() || sh_io::installed()
    }

    pub fn shutdown(&self) {
        self.recon.flush_vfs_events();
        input::detach_hwnd();
    }
}
