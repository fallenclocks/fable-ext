//! The swapchain and file-open hooks on `[core] runtime = "sledgehammer"`.
//!
//! `sledgehammer-io` owns the detours (`CreateFileW`, DirectStorage `OpenFile`, the DXGI
//! swapchain methods and `ExitProcess`); this module plugs FableExt's existing handlers
//! into them, so the work done per call and its order match FableExt's own detours in
//! [`super::hooks`]:
//!
//! 1. Per outer `Present`: FableExt's frame tick ([`crate::frame::on_present`], which
//!    drives the runtime tick and Stage 1 boot), then the late DirectStorage retry, then
//!    the overlay frame. Sledgehammer runs its frame chain (the first two, in priority
//!    order) before it dispatches the `Present` event (the overlay).
//! 2. Swapchain creation, resize and color space go to the same `dx12_overlay` handlers.
//! 3. `ExitProcess` forwards the exit code and runs FableExt's exit callback.
//! 4. File opens are answered by [`VfsRedirectPolicy`] over the same VFS table.
//!
//! XInput and the user32 input hooks are not swapchain or file hooks: they stay on
//! FableExt's own MinHook code on both paths (the MinHook state is shared).

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once};

use minhook::MinHook;
use sledgehammer_hook::{platform_backend, HookBackend};
use sledgehammer_io::files::{self, FileHookOptions, HookState};
use sledgehammer_io::frame;
use sledgehammer_io::swapchain::{
    self, Dx12Hooks as ShDx12Hooks, SwapchainEvent, SwapchainHookConfig,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_COLOR_SPACE_TYPE, DXGI_FORMAT};

use super::hooks::Dx12Hooks;
use super::{dx12_overlay, input};
use crate::recon::ReconLogger;
use crate::sh_redirect::VfsRedirectPolicy;
use crate::vfs::VfsOverrideTable;

/// Frame-chain priority of FableExt's tick: runs first, as in FableExt's own detour.
const TICK_PRIORITY: i32 = 0;
/// Frame-chain priority of the late DirectStorage retry: right after the tick.
const DSTORAGE_POLL_PRIORITY: i32 = 10;
/// Swapchain-event priority of the overlay handlers.
const OVERLAY_PRIORITY: i32 = 0;

static INSTALL_ONCE: Once = Once::new();
static INSTALLED: AtomicBool = AtomicBool::new(false);

/// Installs the Sledgehammer-backed hooks once per process.
pub(crate) fn install_once(
    vfs: Arc<VfsOverrideTable>,
    recon: Arc<ReconLogger>,
    install_vfs: bool,
    dx12: Dx12Hooks,
) {
    INSTALL_ONCE.call_once(|| {
        dx12_overlay::set_recon_logger(Arc::clone(&recon));
        let backend: Arc<dyn HookBackend> = Arc::from(platform_backend());
        let recon_enabled = recon.is_enabled();

        // Callbacks first, so nothing the hooks see is missed.
        frame::frame_hooks().register(TICK_PRIORITY, Arc::new(|_dt| crate::frame::on_present()));
        frame::set_exit_callback(Some(Arc::new(|| {
            if let Some(code) = frame::exit_code() {
                crate::frame::record_exit_code(code);
            }
            crate::frame::on_process_exit();
        })));

        if install_vfs || recon_enabled {
            install_file_hooks(&backend, vfs, &recon, install_vfs);
        }

        let mode = match dx12 {
            Dx12Hooks::None => None,
            Dx12Hooks::PresentOnly => Some(ShDx12Hooks::PresentOnly),
            Dx12Hooks::Full => Some(ShDx12Hooks::Full),
        };
        if let Some(mode) = mode {
            register_overlay_events(Arc::clone(&recon));
            if mode == ShDx12Hooks::Full {
                input::install_dynamic_xinput_hook();
                input::install_user32_input_hooks();
                // SAFETY: Enables the input detours queued just above; hooks already
                // enabled (Sledgehammer's) are left as they are.
                let _ = unsafe { MinHook::enable_all_hooks() };
            }
        }
        install_swapchain_hooks(backend, mode, &recon);
        INSTALLED.store(true, Ordering::Release);
    });
}

/// `true` once the Sledgehammer-backed hooks are in.
pub(crate) fn installed() -> bool {
    INSTALLED.load(Ordering::Acquire)
}

fn install_file_hooks(
    backend: &Arc<dyn HookBackend>,
    vfs: Arc<VfsOverrideTable>,
    recon: &Arc<ReconLogger>,
    install_vfs: bool,
) {
    let policy = Arc::new(VfsRedirectPolicy::new(vfs, Some(Arc::clone(recon))));
    let options = FileHookOptions {
        create_file_w: install_vfs,
        direct_storage: true,
    };
    match files::install(Arc::clone(backend), policy, options) {
        Ok(status) => {
            recon.record_vfs(format!(
                "sledgehammer-io file hooks: CreateFileW {:?}, DirectStorage {:?}",
                status.create_file_w, status.direct_storage
            ));
            if status.direct_storage == HookState::Pending {
                // dstorage.dll is often loaded after us; retry from Present.
                let recon = Arc::clone(recon);
                frame::frame_hooks().register(
                    DSTORAGE_POLL_PRIORITY,
                    Arc::new(move |_dt| {
                        if files::poll_late_directstorage() {
                            recon.record_directstorage(
                                "IDStorageFactory::OpenFile hooked after late dstorage.dll load",
                            );
                        }
                    }),
                );
            }
        }
        Err(err) => {
            tracing::warn!(error = %err, "sledgehammer-io file hooks failed");
            recon.record_vfs(format!("sledgehammer-io file hooks failed: {err}"));
        }
    }
}

fn install_swapchain_hooks(
    backend: Arc<dyn HookBackend>,
    mode: Option<ShDx12Hooks>,
    recon: &ReconLogger,
) {
    let Some(mode) = mode else {
        // Keep ExitProcess parity with `hooks::install_hooks_once` even when DX12 hooks are
        // disabled (`dx12_hooks_enabled = false`), so pending saves and logs still flush on exit.
        super::hooks::install_exit_process_hook_standalone();
        recon.record_dxgi(
            "sledgehammer-io swapchain hooks disabled (Dx12Hooks::None); installed standalone ExitProcess hook",
        );
        return;
    };
    let config = SwapchainHookConfig {
        hooks: mode,
        exit_process: true,
        late_boot_watch: true,
    };
    match swapchain::install(backend, &config) {
        Ok(report) => {
            recon.record_dxgi(format!(
                "sledgehammer-io swapchain hooks: {} installed, {} failed",
                report.hooked.len(),
                report.failed.len()
            ));
            for (point, err) in report.failed {
                tracing::warn!(%point, error = %err, "sledgehammer-io hook failed");
                recon.record_dxgi(format!("sledgehammer-io {point} failed: {err}"));
            }
        }
        Err(err) => {
            tracing::warn!(error = %err, "sledgehammer-io swapchain hooks failed");
            recon.record_dxgi(format!("sledgehammer-io swapchain hooks failed: {err}"));
        }
    }
}

/// Sends Sledgehammer's swapchain events to the overlay handlers FableExt's own detours
/// call, and logs DXGI swapchain recon entries when recon mode is enabled.
fn register_overlay_events(recon: Arc<ReconLogger>) {
    swapchain::swapchain_events().register(
        OVERLAY_PRIORITY,
        Arc::new(move |event: &SwapchainEvent| match *event {
            SwapchainEvent::Created {
                queue,
                swapchain,
                format,
            } => {
                if recon.is_enabled() {
                    recon.record_dxgi(format!(
                        "swapchain created (sledgehammer-io) sc=0x{swapchain:X} queue=0x{queue:X} format={format}"
                    ));
                }
                dx12_overlay::observe_swapchain_created(
                    queue as *mut c_void,
                    swapchain as *mut c_void,
                );
            }
            SwapchainEvent::Present { swapchain } => {
                dx12_overlay::render_overlay_frame(swapchain as *mut c_void);
            }
            SwapchainEvent::BeforeResize { swapchain, format } => {
                if recon.is_enabled() {
                    recon.record_dxgi(format!(
                        "swapchain resize (sledgehammer-io) sc=0x{swapchain:X} format={format}"
                    ));
                }
                dx12_overlay::before_resize_buffers(
                    swapchain as *mut c_void,
                    DXGI_FORMAT(format as i32),
                );
            }
            SwapchainEvent::AfterResize { swapchain, .. } => {
                dx12_overlay::after_resize_buffers(swapchain as *mut c_void);
            }
            SwapchainEvent::ColorSpace {
                swapchain,
                color_space,
            } => {
                if recon.is_enabled() {
                    recon.record_dxgi(format!(
                        "swapchain color space (sledgehammer-io) sc=0x{swapchain:X} color_space={color_space}"
                    ));
                }
                dx12_overlay::on_set_color_space1(
                    swapchain as *mut c_void,
                    DXGI_COLOR_SPACE_TYPE(color_space),
                );
            }
        }),
    );
}
