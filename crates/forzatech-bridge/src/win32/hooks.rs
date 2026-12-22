//! MinHook detours for DXGI, Direct3D 12, and USVFS-safe `CreateFileW`.

#![allow(unsafe_code)]

use std::cell::Cell;
use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock};

use minhook::MinHook;
use windows::core::{s, w, IUnknown, Interface, BOOL, GUID, HRESULT, PCWSTR};
use windows::Win32::Foundation::{E_FAIL, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Direct3D12::{
    D3D12CreateDevice, ID3D12CommandQueue, ID3D12Device, D3D12_COMMAND_LIST_TYPE_DIRECT,
    D3D12_COMMAND_QUEUE_DESC, D3D12_COMMAND_QUEUE_FLAG_NONE,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_COLOR_SPACE_TYPE, DXGI_FORMAT, DXGI_FORMAT_R8G8B8A8_UNORM,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory2, IDXGIFactory2_Vtbl, IDXGIFactory4,
    IDXGIOutput, IDXGISwapChain, IDXGISwapChain3, IDXGISwapChain3_Vtbl, IDXGISwapChain_Vtbl,
    DXGI_PRESENT, DXGI_PRESENT_PARAMETERS, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::Storage::FileSystem::{
    FILE_CREATION_DISPOSITION, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_MODE,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EnumWindows, GetWindowThreadProcessId,
    IsWindowVisible, RegisterClassExW, UnregisterClassW, WINDOW_EX_STYLE, WNDCLASSEXW,
    WS_OVERLAPPEDWINDOW,
};

use crate::game_folder::{may_change_file, reads_file};
use crate::recon::ReconLogger;
use crate::vfs::{InHookGuard, VfsOverrideTable};
use crate::win32::{dx12_overlay, input};

static VFS_HOOK_CONTEXT: OnceLock<Arc<VfsOverrideTable>> = OnceLock::new();
static RECON_HOOK_CONTEXT: OnceLock<Arc<ReconLogger>> = OnceLock::new();
static HOOKS_INSTALL_ONCE: Once = Once::new();
static HOOKS_INSTALLED: AtomicBool = AtomicBool::new(false);

static ORIG_CREATE_FILE_W: AtomicUsize = AtomicUsize::new(0);
static ORIG_DSTORAGE_OPEN_FILE: AtomicUsize = AtomicUsize::new(0);
static ORIG_CREATE_SWAPCHAIN_FOR_HWND: AtomicUsize = AtomicUsize::new(0);
static ORIG_PRESENT: AtomicUsize = AtomicUsize::new(0);
static ORIG_PRESENT1: AtomicUsize = AtomicUsize::new(0);
static ORIG_RESIZE_BUFFERS: AtomicUsize = AtomicUsize::new(0);
static ORIG_RESIZE_BUFFERS1: AtomicUsize = AtomicUsize::new(0);
static ORIG_SET_COLOR_SPACE1: AtomicUsize = AtomicUsize::new(0);
static ORIG_CREATE_SWAPCHAIN: AtomicUsize = AtomicUsize::new(0);
static ORIG_EXIT_PROCESS: AtomicUsize = AtomicUsize::new(0);
/// Set when the DirectStorage hook is wanted but `dstorage.dll` was not loaded at install time.
static DSTORAGE_RETRY_PENDING: AtomicBool = AtomicBool::new(false);
static PRESENTS_SINCE_DSTORAGE_PROBE: AtomicUsize = AtomicUsize::new(0);
/// Present calls between `dstorage.dll` probes while the DirectStorage hook is still pending.
const DSTORAGE_PROBE_INTERVAL_FRAMES: usize = 120;
/// `true` for [`Dx12Hooks::Full`]: hook resize and color space from the game swapchain too.
static FULL_DX12_HOOKS: AtomicBool = AtomicBool::new(false);

thread_local! {
    static IN_DXGI_PRESENT: Cell<bool> = const { Cell::new(false) };
    /// Set while the late-boot probe creates its own swapchain, so the creation detours
    /// don't treat it as the game's.
    static IN_LATE_PROBE: Cell<bool> = const { Cell::new(false) };
}

/// `{6924ea0c-c3cd-4826-b10a-f64f4ed927c1}` (`IID_IDStorageFactory`).
const IID_IDSTORAGE_FACTORY: GUID = GUID::from_values(
    0x6924_ea0c,
    0xc3cd,
    0x4826,
    [0xb1, 0x0a, 0xf6, 0x4f, 0x4e, 0xd9, 0x27, 0xc1],
);

type DStorageGetFactoryProc =
    unsafe extern "system" fn(riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT;

type DStorageOpenFileFn = unsafe extern "system" fn(
    this: *mut c_void,
    path: PCWSTR,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT;

type ComReleaseFn = unsafe extern "system" fn(this: *mut c_void) -> u32;

type CreateFileWFn = unsafe extern "system" fn(
    PCWSTR,
    u32,
    FILE_SHARE_MODE,
    *const SECURITY_ATTRIBUTES,
    FILE_CREATION_DISPOSITION,
    FILE_FLAGS_AND_ATTRIBUTES,
    HANDLE,
) -> HANDLE;

type CreateSwapChainForHwndFn = unsafe extern "system" fn(
    *mut c_void,
    *mut c_void,
    HWND,
    *const DXGI_SWAP_CHAIN_DESC1,
    *const c_void,
    *mut c_void,
    *mut *mut c_void,
) -> HRESULT;

type PresentFn = unsafe extern "system" fn(*mut c_void, u32, DXGI_PRESENT) -> HRESULT;
type Present1Fn = unsafe extern "system" fn(
    *mut c_void,
    u32,
    DXGI_PRESENT,
    *const DXGI_PRESENT_PARAMETERS,
) -> HRESULT;
type ResizeBuffersFn =
    unsafe extern "system" fn(*mut c_void, u32, u32, u32, DXGI_FORMAT, u32) -> HRESULT;
type ResizeBuffers1Fn = unsafe extern "system" fn(
    *mut c_void,
    u32,
    u32,
    u32,
    DXGI_FORMAT,
    u32,
    *const u32,
    *const *mut c_void,
) -> HRESULT;
type SetColorSpace1Fn = unsafe extern "system" fn(*mut c_void, DXGI_COLOR_SPACE_TYPE) -> HRESULT;
type CreateSwapChainFn =
    unsafe extern "system" fn(*mut c_void, *mut c_void, *const c_void, *mut *mut c_void) -> HRESULT;
type ExitProcessFn = unsafe extern "system" fn(u32);

/// Which DX12/DXGI detours to install.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dx12Hooks {
    /// No DX12 hooks (`dx12_hooks_enabled = false`).
    None,
    /// Present and Present1 only (taken from the game's swapchain): enough to drive boot
    /// and ticks (safe mode).
    PresentOnly,
    /// Present plus resize and color space, the overlay's queue binding, and XInput
    /// (overlay or recon on).
    Full,
}

/// Installs runtime MinHook detours once per process.
pub(crate) fn install_hooks_once(
    vfs: Arc<VfsOverrideTable>,
    recon: Arc<ReconLogger>,
    install_vfs: bool,
    dx12: Dx12Hooks,
) {
    let recon_enabled = recon.is_enabled();
    let _ = VFS_HOOK_CONTEXT.set(vfs);
    let _ = RECON_HOOK_CONTEXT.set(recon.clone());
    dx12_overlay::set_recon_logger(recon);

    HOOKS_INSTALL_ONCE.call_once(|| {
        let mut seen_targets = HashSet::<usize>::new();

        if install_vfs {
            install_create_file_w_hook(&mut seen_targets);
        }

        if recon_enabled || install_vfs {
            install_dynamic_directstorage_hook(&mut seen_targets);
            if ORIG_DSTORAGE_OPEN_FILE.load(Ordering::Acquire) == 0 {
                // dstorage.dll is often loaded after us; Present probes for it again.
                DSTORAGE_RETRY_PENDING.store(true, Ordering::Release);
            }
        }

        if dx12 != Dx12Hooks::None {
            FULL_DX12_HOOKS.store(dx12 == Dx12Hooks::Full, Ordering::Release);
            // Both modes take Present from the game's own swapchain (creation detours,
            // or the late-boot probe).
            install_dx12_vtable_hooks(&mut seen_targets);
            if dx12 == Dx12Hooks::Full {
                input::install_dynamic_xinput_hook();
                input::install_user32_input_hooks();
            }
            spawn_late_swapchain_watch();
        }

        install_exit_process_hook(&mut seen_targets);

        // SAFETY: Enable all queued MinHook detours atomically.
        let _ = unsafe { MinHook::enable_all_hooks() };
        HOOKS_INSTALLED.store(true, Ordering::Release);
    });
}

#[must_use]
pub(crate) fn hooks_installed() -> bool {
    HOOKS_INSTALLED.load(Ordering::Acquire)
}

/// Creates (but does not enable) a hook. Returns `true` if a new hook was created.
fn install_unique_hook(
    seen: &mut HashSet<usize>,
    target: *mut c_void,
    detour: *mut c_void,
    orig_slot: &AtomicUsize,
) -> bool {
    let addr = target as usize;
    if addr == 0 || !seen.insert(addr) {
        return false;
    }
    // SAFETY: Creating a MinHook detour on a distinct target function pointer.
    if let Ok(trampoline) = unsafe { MinHook::create_hook(target, detour) } {
        orig_slot.store(trampoline as usize, Ordering::Release);
        return true;
    }
    false
}

fn install_create_file_w_hook(seen: &mut HashSet<usize>) {
    let target_opt = unsafe {
        GetModuleHandleW(w!("kernelbase.dll"))
            .ok()
            .and_then(|h| GetProcAddress(h, s!("CreateFileW")))
            .or_else(|| {
                GetModuleHandleW(w!("kernel32.dll"))
                    .ok()
                    .and_then(|h| GetProcAddress(h, s!("CreateFileW")))
            })
    };
    if let Some(target) = target_opt {
        install_unique_hook(
            seen,
            target as *mut c_void,
            create_file_w_detour as *mut c_void,
            &ORIG_CREATE_FILE_W,
        );
    }
}

fn install_exit_process_hook(seen: &mut HashSet<usize>) {
    // SAFETY: Resolving an export of the already-loaded kernel32.dll.
    let target_opt = unsafe {
        GetModuleHandleW(w!("kernel32.dll"))
            .ok()
            .and_then(|h| GetProcAddress(h, s!("ExitProcess")))
    };
    if let Some(target) = target_opt {
        install_unique_hook(
            seen,
            target as *mut c_void,
            exit_process_detour as *mut c_void,
            &ORIG_EXIT_PROCESS,
        );
    }
}

/// Installs and enables only the `kernel32!ExitProcess` detour.
///
/// Used by [`super::sh_io`] when DX12 hooks are disabled (`Dx12Hooks::None`) so process-exit
/// flushing (`#272`) still runs on `[core] runtime = "sledgehammer"`, matching [`install_hooks_once`].
pub(crate) fn install_exit_process_hook_standalone() {
    if ORIG_EXIT_PROCESS.load(Ordering::Acquire) != 0 {
        return;
    }
    let mut seen = HashSet::new();
    install_exit_process_hook(&mut seen);
    if ORIG_EXIT_PROCESS.load(Ordering::Acquire) != 0 {
        // SAFETY: Enables the ExitProcess detour just created; existing hooks are unchanged.
        let _ = unsafe { MinHook::enable_all_hooks() };
    }
}

/// Runs on the render thread from Present: every few seconds, tries the DirectStorage hook
/// again until `dstorage.dll` shows up, then stops.
fn retry_directstorage_hook_if_pending() {
    if !DSTORAGE_RETRY_PENDING.load(Ordering::Acquire) {
        return;
    }
    let n = PRESENTS_SINCE_DSTORAGE_PROBE.fetch_add(1, Ordering::AcqRel);
    if !n.is_multiple_of(DSTORAGE_PROBE_INTERVAL_FRAMES) {
        return;
    }
    let mut seen = HashSet::new();
    install_dynamic_directstorage_hook(&mut seen);
    if ORIG_DSTORAGE_OPEN_FILE.load(Ordering::Acquire) != 0 {
        DSTORAGE_RETRY_PENDING.store(false, Ordering::Release);
        // SAFETY: Enables the detour just created; already-enabled hooks are left as they are.
        let _ = unsafe { MinHook::enable_all_hooks() };
        if let Some(recon) = RECON_HOOK_CONTEXT.get() {
            recon.record_directstorage(
                "IDStorageFactory::OpenFile hooked after late dstorage.dll load",
            );
        }
    }
}

fn install_dynamic_directstorage_hook(seen: &mut HashSet<usize>) {
    // SAFETY: Probe already-loaded `dstorage.dll` without triggering new DLL loads.
    let Ok(hmod) = (unsafe { GetModuleHandleW(w!("dstorage.dll")) }) else {
        return;
    };
    if hmod.is_invalid() {
        return;
    }

    // SAFETY: Resolve factory entrypoint exclusively at runtime via `GetProcAddress`.
    let Some(factory_proc) = (unsafe { GetProcAddress(hmod, s!("DStorageGetFactory")) }) else {
        return;
    };
    let factory_proc_addr = factory_proc as usize;
    if factory_proc_addr == 0 {
        return;
    }
    // SAFETY: `DStorageGetFactory` signature is `HRESULT (REFIID, void**)`.
    let get_factory =
        unsafe { core::mem::transmute::<usize, DStorageGetFactoryProc>(factory_proc_addr) };

    let mut factory_ptr: *mut c_void = core::ptr::null_mut();
    // SAFETY: Acquire temporary `IDStorageFactory` pointer to inspect COM vtable slot 4.
    let hr = unsafe { get_factory(&IID_IDSTORAGE_FACTORY, &mut factory_ptr) };
    if hr.is_err() || factory_ptr.is_null() {
        return;
    }

    // SAFETY: First word of a COM interface pointer is its vtable pointer.
    let vtable_ptr = unsafe { *(factory_ptr.cast::<*const *const c_void>()) };
    if !vtable_ptr.is_null() {
        // `IDStorageFactory` vtable: 0=QueryInterface, 1=AddRef, 2=Release, 3=CreateQueue, 4=OpenFile
        // SAFETY: Slot 4 points to `IDStorageFactory::OpenFile`.
        let open_file_slot = unsafe { *vtable_ptr.add(4) };
        if !open_file_slot.is_null() {
            install_unique_hook(
                seen,
                open_file_slot as *mut c_void,
                dstorage_open_file_detour as *mut c_void,
                &ORIG_DSTORAGE_OPEN_FILE,
            );
        }

        // SAFETY: Slot 2 points to `IUnknown::Release`.
        let release_slot = unsafe { *vtable_ptr.add(2) };
        let release_addr = release_slot as usize;
        if release_addr != 0 {
            let release_fn = unsafe { core::mem::transmute::<usize, ComReleaseFn>(release_addr) };
            // SAFETY: Release temporary COM reference obtained from `get_factory`.
            let _ = unsafe { release_fn(factory_ptr) };
        }
    }
}

/// Hooks only the DXGI factory's swapchain-creation methods. No probe device, queue,
/// window or swapchain is created: Present/ResizeBuffers/SetColorSpace1 are hooked later
/// from the vtable of the swapchain the game itself creates (see
/// [`hook_game_swapchain_vtable`]), so a wrapper swapchain (frame generation, Streamline)
/// or a different adapter's implementation is what we actually hook.
fn install_dx12_vtable_hooks(seen: &mut HashSet<usize>) {
    // SAFETY: Creating a DXGI factory has no side effects beyond the object itself.
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory2>() }) else {
        return;
    };
    let f_vt: &IDXGIFactory2_Vtbl = Interface::vtable(&factory);
    install_unique_hook(
        seen,
        f_vt.CreateSwapChainForHwnd as *mut c_void,
        create_swap_chain_for_hwnd_detour as *mut c_void,
        &ORIG_CREATE_SWAPCHAIN_FOR_HWND,
    );
    install_unique_hook(
        seen,
        f_vt.base__.base__.CreateSwapChain as *mut c_void,
        create_swap_chain_detour as *mut c_void,
        &ORIG_CREATE_SWAPCHAIN,
    );
    // Remember the factory targets so later swapchain-vtable installs never re-hook them.
    let mut later = SWAPCHAIN_HOOK_TARGETS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    later
        .get_or_insert_with(HashSet::new)
        .extend(seen.iter().copied());
}

/// Late boot: how long one of our process's windows must be visible, with no swapchain
/// creation observed, before we assume the game created its swapchain before our hooks.
const LATE_SWAPCHAIN_GRACE_MS: u32 = 5_000;
const LATE_SWAPCHAIN_POLL_MS: u32 = 250;
/// Stop watching after this long (a process that never shows a window never presents).
const LATE_SWAPCHAIN_GIVE_UP_MS: u32 = 180_000;

/// Starts a watcher for the late-boot case (fallback thread, 5 s IAT safety net, forced
/// fallback): if the game already created its swapchain before our creation detours were
/// installed, Present is never hooked from it. When a window of ours stays visible for
/// [`LATE_SWAPCHAIN_GRACE_MS`] without a creation call, Present/ResizeBuffers are hooked
/// from a throwaway probe swapchain instead, and a recon warning is written. The overlay
/// stays off for such pre-existing swapchains, because their creation queue is unknown.
fn spawn_late_swapchain_watch() {
    let _ = std::thread::Builder::new()
        .name("fablex-late-swapchain".into())
        .spawn(|| {
            let mut visible_ms = 0u32;
            let mut total_ms = 0u32;
            while total_ms < LATE_SWAPCHAIN_GIVE_UP_MS {
                std::thread::sleep(std::time::Duration::from_millis(u64::from(
                    LATE_SWAPCHAIN_POLL_MS,
                )));
                total_ms += LATE_SWAPCHAIN_POLL_MS;
                if ORIG_PRESENT.load(Ordering::Acquire) != 0 {
                    return; // A game swapchain creation was observed and hooked.
                }
                if process_has_visible_window() {
                    visible_ms += LATE_SWAPCHAIN_POLL_MS;
                } else {
                    visible_ms = 0;
                }
                if visible_ms >= LATE_SWAPCHAIN_GRACE_MS {
                    hook_present_from_probe_swapchain();
                    return;
                }
            }
        });
}

unsafe extern "system" fn find_visible_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let mut pid = 0u32;
    // SAFETY: `hwnd` comes from EnumWindows; `pid` is writable.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    // SAFETY: `lparam` carries a pointer to the caller's `(u32, bool)` for this call only.
    let state = unsafe { &mut *(lparam.0 as *mut (u32, bool)) };
    // SAFETY: Plain query on a window handle.
    if pid == state.0 && unsafe { IsWindowVisible(hwnd) }.as_bool() {
        state.1 = true;
        return BOOL(0); // Stop enumerating.
    }
    BOOL(1)
}

fn process_has_visible_window() -> bool {
    // SAFETY: No preconditions.
    let mut state = (unsafe { GetCurrentProcessId() }, false);
    // SAFETY: The callback only touches `state` during this call.
    let _ = unsafe {
        EnumWindows(
            Some(find_visible_window),
            LPARAM(&mut state as *mut (u32, bool) as isize),
        )
    };
    state.1
}

unsafe extern "system" fn probe_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Default handling for the hidden probe window.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Creates a hidden window, a device, a queue and a tiny swapchain only to read the DXGI
/// swapchain vtable, hooks it, then destroys everything. Used only in the late-boot case.
fn hook_present_from_probe_swapchain() {
    let class_name = w!("FableExtLateSwapchainProbe");
    // SAFETY: NULL module = host EXE handle.
    let hinstance = unsafe { GetModuleHandleW(PCWSTR::null()) }
        .map(|h| HINSTANCE(h.0))
        .unwrap_or_default();
    let wc = WNDCLASSEXW {
        cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(probe_wnd_proc),
        hInstance: hinstance,
        lpszClassName: class_name,
        ..Default::default()
    };
    // SAFETY: Registering a private window class with a valid descriptor.
    let atom = unsafe { RegisterClassExW(&wc) };
    // SAFETY: Creating a hidden (never shown) 64x64 window.
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            w!("FableExtProbe"),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            64,
            64,
            None,
            None,
            Some(hinstance),
            None,
        )
    };
    let hooked = match hwnd {
        Ok(hwnd) => {
            let hooked = probe_swapchain_on(hwnd);
            // SAFETY: Destroying the window we created above.
            let _ = unsafe { DestroyWindow(hwnd) };
            hooked
        }
        Err(_) => false,
    };
    if atom != 0 {
        // SAFETY: Unregistering the class we registered above.
        let _ = unsafe { UnregisterClassW(class_name, Some(hinstance)) };
    }
    if let Some(recon) = RECON_HOOK_CONTEXT.get() {
        recon.record_dxgi(if hooked {
            "late boot: no swapchain creation observed; Present hooked from a probe swapchain \
             (overlay stays off for the pre-existing swapchain)"
                .to_string()
        } else {
            "late boot: no swapchain creation observed and the probe swapchain failed; \
             Present is not hooked"
                .to_string()
        });
    }
}

fn probe_swapchain_on(hwnd: HWND) -> bool {
    // SAFETY: Creating a DXGI factory has no side effects beyond the object itself.
    let Ok(factory4) = (unsafe { CreateDXGIFactory1::<IDXGIFactory4>() }) else {
        return false;
    };
    let mut device_opt: Option<ID3D12Device> = None;
    // SAFETY: Creating a device on the default adapter; WARP if that fails.
    if unsafe { D3D12CreateDevice(None::<&IUnknown>, D3D_FEATURE_LEVEL_11_0, &mut device_opt) }
        .is_err()
    {
        if let Ok(warp) = unsafe { factory4.EnumWarpAdapter::<IDXGIAdapter>() } {
            let _ = unsafe { D3D12CreateDevice(&warp, D3D_FEATURE_LEVEL_11_0, &mut device_opt) };
        }
    }
    let Some(device) = device_opt else {
        return false;
    };
    let q_desc = D3D12_COMMAND_QUEUE_DESC {
        Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
        Priority: 0,
        Flags: D3D12_COMMAND_QUEUE_FLAG_NONE,
        NodeMask: 0,
    };
    // SAFETY: Valid queue descriptor.
    let Ok(queue) = (unsafe { device.CreateCommandQueue::<ID3D12CommandQueue>(&q_desc) }) else {
        return false;
    };
    let Ok(factory2) = factory4.cast::<IDXGIFactory2>() else {
        return false;
    };
    let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: 64,
        Height: 64,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        Stereo: false.into(),
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
        Flags: 0,
    };
    IN_LATE_PROBE.with(|f| f.set(true));
    // SAFETY: Valid queue, window and descriptor; goes through our creation detour, which
    // skips it because `IN_LATE_PROBE` is set.
    let sc = unsafe {
        factory2.CreateSwapChainForHwnd(&queue, hwnd, &sc_desc, None, None::<&IDXGIOutput>)
    };
    IN_LATE_PROBE.with(|f| f.set(false));
    let Ok(sc1) = sc else {
        return false;
    };
    hook_game_swapchain_vtable(sc1.as_raw(), "late-boot probe swapchain");
    ORIG_PRESENT.load(Ordering::Acquire) != 0
}

/// Hook targets already installed (shared by the one-time install and the lazy
/// swapchain-vtable install).
static SWAPCHAIN_HOOK_TARGETS: Mutex<Option<HashSet<usize>>> = Mutex::new(None);

/// Hooks Present/Present1/ResizeBuffers/ResizeBuffers1/SetColorSpace1 using the vtable of
/// a swapchain the game just created. Idempotent per target address.
fn hook_game_swapchain_vtable(raw_swapchain: *mut c_void, source: &str) {
    if raw_swapchain.is_null() {
        return;
    }
    // SAFETY: Borrow the freshly created swapchain without changing its refcount.
    let Some(sc) = (unsafe { IDXGISwapChain::from_raw_borrowed(&raw_swapchain) }) else {
        return;
    };
    let mut guard = SWAPCHAIN_HOOK_TARGETS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let seen = guard.get_or_insert_with(HashSet::new);
    let mut new_targets: Vec<*mut c_void> = Vec::new();
    let mut add = |seen: &mut HashSet<usize>,
                   target: *mut c_void,
                   detour: *mut c_void,
                   slot: &AtomicUsize| {
        // One trampoline slot per method: a second, different implementation (a wrapper
        // swapchain created after the native one, or vice versa) would overwrite the slot
        // and make the first implementation's detour call the wrong original. Keep the
        // first hook only.
        if slot.load(Ordering::Acquire) != 0 {
            return;
        }
        if install_unique_hook(seen, target, detour, slot) {
            new_targets.push(target);
        }
    };

    let vt0: &IDXGISwapChain_Vtbl = Interface::vtable(sc);
    add(
        seen,
        vt0.Present as *mut c_void,
        present_detour as *mut c_void,
        &ORIG_PRESENT,
    );
    let full = FULL_DX12_HOOKS.load(Ordering::Acquire);
    if full {
        add(
            seen,
            vt0.ResizeBuffers as *mut c_void,
            resize_buffers_detour as *mut c_void,
            &ORIG_RESIZE_BUFFERS,
        );
    }
    if let Ok(sc3) = sc.cast::<IDXGISwapChain3>() {
        let vt3: &IDXGISwapChain3_Vtbl = Interface::vtable(&sc3);
        add(
            seen,
            vt3.base__.base__.Present1 as *mut c_void,
            present1_detour as *mut c_void,
            &ORIG_PRESENT1,
        );
    }
    if let (true, Ok(sc3)) = (full, sc.cast::<IDXGISwapChain3>()) {
        let vt3: &IDXGISwapChain3_Vtbl = Interface::vtable(&sc3);
        add(
            seen,
            vt3.ResizeBuffers1 as *mut c_void,
            resize_buffers1_detour as *mut c_void,
            &ORIG_RESIZE_BUFFERS1,
        );
        add(
            seen,
            vt3.SetColorSpace1 as *mut c_void,
            set_color_space1_detour as *mut c_void,
            &ORIG_SET_COLOR_SPACE1,
        );
    }
    drop(guard);
    for target in new_targets {
        // SAFETY: Enabling a hook created above; the trampoline is already published.
        let _ = unsafe { MinHook::enable_hook(target) };
    }
    if let Some(recon) = RECON_HOOK_CONTEXT.get() {
        recon.record_dxgi(format!(
            "swapchain vtable hooked from {source} sc=0x{:X} vtbl=0x{:X}",
            raw_swapchain as usize, vt0 as *const IDXGISwapChain_Vtbl as usize
        ));
    }
}

unsafe extern "system" fn create_file_w_detour(
    lp_filename: PCWSTR,
    dw_desired_access: u32,
    dw_share_mode: FILE_SHARE_MODE,
    lp_security_attributes: *const SECURITY_ATTRIBUTES,
    dw_creation_disposition: FILE_CREATION_DISPOSITION,
    dw_flags_and_attributes: FILE_FLAGS_AND_ATTRIBUTES,
    h_template_file: HANDLE,
) -> HANDLE {
    let orig = ORIG_CREATE_FILE_W.load(Ordering::Acquire);
    let func = unsafe { core::mem::transmute::<usize, CreateFileWFn>(orig) };

    let Some(_guard) = InHookGuard::try_enter() else {
        return unsafe {
            func(
                lp_filename,
                dw_desired_access,
                dw_share_mode,
                lp_security_attributes,
                dw_creation_disposition,
                dw_flags_and_attributes,
                h_template_file,
            )
        };
    };

    // Hot path: no heap allocation unless recon logging is switched on.
    if let Some(raw) = unsafe { pcwstr_as_slice(lp_filename) } {
        const GENERIC_WRITE_MASK: u32 = 0x4000_0000;
        const GENERIC_ALL_MASK: u32 = 0x1000_0000;
        const FILE_WRITE_DATA_MASK: u32 = 0x0002;
        const FILE_APPEND_DATA_MASK: u32 = 0x0004;
        const CREATE_ALWAYS_VAL: u32 = 2;
        const TRUNCATE_EXISTING_VAL: u32 = 5;
        let is_write = (dw_desired_access
            & (GENERIC_WRITE_MASK
                | GENERIC_ALL_MASK
                | FILE_WRITE_DATA_MASK
                | FILE_APPEND_DATA_MASK))
            != 0
            || matches!(
                dw_creation_disposition.0,
                CREATE_ALWAYS_VAL | TRUNCATE_EXISTING_VAL
            );
        if is_write || reads_file(dw_desired_access) {
            let _ = fablex_bridge_api::level0_save_observer().observe_wide(raw, is_write);
        }

        let recon = RECON_HOOK_CONTEXT.get().filter(|r| r.is_enabled());
        if let Some(recon) = recon {
            recon.record_vfs(format!(
                "CreateFileW open {}",
                String::from_utf16_lossy(raw)
            ));
        }
        if let Some(vfs) = VFS_HOOK_CONTEXT.get() {
            let may_change = may_change_file(dw_desired_access, dw_creation_disposition.0);
            let redirected = vfs.resolve_open(raw, may_change, |target| {
                if let Some(recon) = recon {
                    recon.record_vfs(format!(
                        "CreateFileW redirect {} -> {}",
                        String::from_utf16_lossy(raw),
                        target.disk_path().display()
                    ));
                }
                // SAFETY: `disk_path_wide` is NUL-terminated and outlives this call.
                unsafe {
                    func(
                        PCWSTR::from_raw(target.disk_path_wide().as_ptr()),
                        dw_desired_access,
                        dw_share_mode,
                        lp_security_attributes,
                        dw_creation_disposition,
                        dw_flags_and_attributes,
                        h_template_file,
                    )
                }
            });
            match redirected {
                Ok(handle) => return handle,
                Err(why) => {
                    if let (Some(recon), Some(note)) = (recon, why.recon_note()) {
                        recon.record_vfs(format!(
                            "CreateFileW {note} {}",
                            String::from_utf16_lossy(raw)
                        ));
                    }
                }
            }
        }
    }

    unsafe {
        func(
            lp_filename,
            dw_desired_access,
            dw_share_mode,
            lp_security_attributes,
            dw_creation_disposition,
            dw_flags_and_attributes,
            h_template_file,
        )
    }
}

unsafe extern "system" fn dstorage_open_file_detour(
    this: *mut c_void,
    path: PCWSTR,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let orig = ORIG_DSTORAGE_OPEN_FILE.load(Ordering::Acquire);
    if orig == 0 {
        return E_FAIL;
    }
    let func = unsafe { core::mem::transmute::<usize, DStorageOpenFileFn>(orig) };

    let Some(_guard) = InHookGuard::try_enter() else {
        return unsafe { func(this, path, riid, ppv) };
    };

    if let Some(raw) = unsafe { pcwstr_as_slice(path) } {
        let recon = RECON_HOOK_CONTEXT.get().filter(|r| r.is_enabled());
        if let Some(recon) = recon {
            recon.record_directstorage(format!(
                "IDStorageFactory::OpenFile {}",
                String::from_utf16_lossy(raw)
            ));
        }
        if let Some(vfs) = VFS_HOOK_CONTEXT.get() {
            let redirected = vfs.resolve_open(raw, false, |target| {
                if let Some(recon) = recon {
                    recon.record_directstorage(format!(
                        "IDStorageFactory::OpenFile redirect {} -> {}",
                        String::from_utf16_lossy(raw),
                        target.disk_path().display()
                    ));
                }
                // SAFETY: `disk_path_wide` is NUL-terminated and outlives this call.
                unsafe {
                    func(
                        this,
                        PCWSTR::from_raw(target.disk_path_wide().as_ptr()),
                        riid,
                        ppv,
                    )
                }
            });
            match redirected {
                Ok(hr) => return hr,
                Err(why) => {
                    if let (Some(recon), Some(note)) = (recon, why.recon_note()) {
                        recon.record_directstorage(format!(
                            "IDStorageFactory::OpenFile {note} {}",
                            String::from_utf16_lossy(raw)
                        ));
                    }
                }
            }
        }
    }

    unsafe { func(this, path, riid, ppv) }
}

unsafe extern "system" fn create_swap_chain_for_hwnd_detour(
    this: *mut c_void,
    p_device: *mut c_void,
    hwnd: HWND,
    p_desc: *const DXGI_SWAP_CHAIN_DESC1,
    p_fullscreen_desc: *const c_void,
    p_restrict_to_output: *mut c_void,
    pp_swapchain: *mut *mut c_void,
) -> HRESULT {
    let orig = ORIG_CREATE_SWAPCHAIN_FOR_HWND.load(Ordering::Acquire);
    let func = unsafe { core::mem::transmute::<usize, CreateSwapChainForHwndFn>(orig) };
    let hr = unsafe {
        func(
            this,
            p_device,
            hwnd,
            p_desc,
            p_fullscreen_desc,
            p_restrict_to_output,
            pp_swapchain,
        )
    };
    if hr.is_ok() && !pp_swapchain.is_null() {
        let sc_raw = unsafe { *pp_swapchain };
        if !IN_LATE_PROBE.with(Cell::get) {
            dx12_overlay::observe_swapchain_created(p_device, sc_raw);
            hook_game_swapchain_vtable(sc_raw, "game swapchain");
        }
    }
    hr
}

unsafe extern "system" fn create_swap_chain_detour(
    this: *mut c_void,
    p_device: *mut c_void,
    p_desc: *const c_void,
    pp_swapchain: *mut *mut c_void,
) -> HRESULT {
    let orig = ORIG_CREATE_SWAPCHAIN.load(Ordering::Acquire);
    let func = unsafe { core::mem::transmute::<usize, CreateSwapChainFn>(orig) };
    let hr = unsafe { func(this, p_device, p_desc, pp_swapchain) };
    if hr.is_ok() && !pp_swapchain.is_null() {
        let sc_raw = unsafe { *pp_swapchain };
        if !IN_LATE_PROBE.with(Cell::get) {
            dx12_overlay::observe_swapchain_created(p_device, sc_raw);
            hook_game_swapchain_vtable(sc_raw, "game swapchain");
        }
    }
    hr
}

unsafe extern "system" fn exit_process_detour(exit_code: u32) {
    // Other threads are still alive here, so the runtime can flush and unload cleanly.
    crate::frame::record_exit_code(exit_code);
    crate::frame::on_process_exit();
    let orig = ORIG_EXIT_PROCESS.load(Ordering::Acquire);
    // SAFETY: `orig` is the MinHook trampoline for `kernel32!ExitProcess`.
    let func = unsafe { core::mem::transmute::<usize, ExitProcessFn>(orig) };
    unsafe { func(exit_code) };
}

unsafe extern "system" fn present_detour(
    this: *mut c_void,
    sync_interval: u32,
    flags: DXGI_PRESENT,
) -> HRESULT {
    let was_in = IN_DXGI_PRESENT.with(|f| {
        let prev = f.get();
        if !prev {
            f.set(true);
        }
        prev
    });
    if !was_in {
        crate::frame::on_present();
        retry_directstorage_hook_if_pending();
        dx12_overlay::render_overlay_frame(this);
    }
    let orig = ORIG_PRESENT.load(Ordering::Acquire);
    let func = unsafe { core::mem::transmute::<usize, PresentFn>(orig) };
    let hr = unsafe { func(this, sync_interval, flags) };
    if !was_in {
        IN_DXGI_PRESENT.with(|f| f.set(false));
    }
    hr
}

unsafe extern "system" fn present1_detour(
    this: *mut c_void,
    sync_interval: u32,
    present_flags: DXGI_PRESENT,
    p_present_parameters: *const DXGI_PRESENT_PARAMETERS,
) -> HRESULT {
    let was_in = IN_DXGI_PRESENT.with(|f| {
        let prev = f.get();
        if !prev {
            f.set(true);
        }
        prev
    });
    if !was_in {
        crate::frame::on_present();
        retry_directstorage_hook_if_pending();
        dx12_overlay::render_overlay_frame(this);
    }
    let orig = ORIG_PRESENT1.load(Ordering::Acquire);
    let func = unsafe { core::mem::transmute::<usize, Present1Fn>(orig) };
    let hr = unsafe { func(this, sync_interval, present_flags, p_present_parameters) };
    if !was_in {
        IN_DXGI_PRESENT.with(|f| f.set(false));
    }
    hr
}

unsafe extern "system" fn resize_buffers_detour(
    this: *mut c_void,
    buffer_count: u32,
    width: u32,
    height: u32,
    new_format: DXGI_FORMAT,
    swapchain_flags: u32,
) -> HRESULT {
    dx12_overlay::before_resize_buffers(this, new_format);
    let orig = ORIG_RESIZE_BUFFERS.load(Ordering::Acquire);
    let func = unsafe { core::mem::transmute::<usize, ResizeBuffersFn>(orig) };
    let hr = unsafe {
        func(
            this,
            buffer_count,
            width,
            height,
            new_format,
            swapchain_flags,
        )
    };
    if hr.is_ok() {
        dx12_overlay::after_resize_buffers(this);
    }
    hr
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn resize_buffers1_detour(
    this: *mut c_void,
    buffer_count: u32,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    swapchain_flags: u32,
    p_creation_node_mask: *const u32,
    pp_present_queue: *const *mut c_void,
) -> HRESULT {
    dx12_overlay::before_resize_buffers(this, format);
    let orig = ORIG_RESIZE_BUFFERS1.load(Ordering::Acquire);
    let func = unsafe { core::mem::transmute::<usize, ResizeBuffers1Fn>(orig) };
    let hr = unsafe {
        func(
            this,
            buffer_count,
            width,
            height,
            format,
            swapchain_flags,
            p_creation_node_mask,
            pp_present_queue,
        )
    };
    if hr.is_ok() {
        dx12_overlay::after_resize_buffers(this);
    }
    hr
}

unsafe extern "system" fn set_color_space1_detour(
    this: *mut c_void,
    color_space: DXGI_COLOR_SPACE_TYPE,
) -> HRESULT {
    dx12_overlay::on_set_color_space1(this, color_space);
    let orig = ORIG_SET_COLOR_SPACE1.load(Ordering::Acquire);
    let func = unsafe { core::mem::transmute::<usize, SetColorSpace1Fn>(orig) };
    unsafe { func(this, color_space) }
}

/// Borrows a NUL-terminated wide string as a slice without copying (bounded at 32,768 units).
pub(super) unsafe fn pcwstr_as_slice<'a>(ptr: PCWSTR) -> Option<&'a [u16]> {
    if ptr.0.is_null() {
        return None;
    }
    let mut len = 0usize;
    while len < 32_768 {
        // SAFETY: Scanning for NUL terminator within the Windows extended-length limit.
        if unsafe { *ptr.0.add(len) } == 0 {
            break;
        }
        len += 1;
    }
    // SAFETY: `len` units up to the NUL terminator are readable.
    Some(unsafe { core::slice::from_raw_parts(ptr.0, len) })
}
