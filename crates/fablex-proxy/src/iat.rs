//! Deferred post-loader-lock EXE PE64 IAT bootstrap for `fablex-proxy`.

#![allow(unsafe_code)]

use std::ffi::{c_void, CStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::Once;

use windows::core::{s, PCSTR, PCWSTR};
use windows::Win32::Foundation::{HMODULE, MAX_PATH};
use windows::Win32::System::LibraryLoader::{
    DisableThreadLibraryCalls, GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW,
    GetProcAddress, LoadLibraryW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_PIN,
};
use windows::Win32::System::Memory::{VirtualProtect, PAGE_PROTECTION_FLAGS, PAGE_READWRITE};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::GetCurrentThreadId;

use crate::chain::{core_dll_path, proxy_chain_candidates, ProxyVariant};

const IMAGE_DOS_SIGNATURE: u16 = 0x5A4D;
const IMAGE_NT_SIGNATURE: u32 = 0x0000_4550;
const IMAGE_NT_OPTIONAL_HDR64_MAGIC: u16 = 0x020B;
const IMAGE_ORDINAL_FLAG64: u64 = 1u64 << 63;

static PROXY_HMODULE: AtomicUsize = AtomicUsize::new(0);
static CORE_HMODULE: AtomicUsize = AtomicUsize::new(0);
static BOOTSTRAP_DONE: AtomicBool = AtomicBool::new(false);
static BOOTSTRAP_TID: AtomicU32 = AtomicU32::new(0);
static BOOTSTRAP_ONCE: Once = Once::new();

struct HookSlot {
    target_name: &'static str,
    replacement: fn() -> usize,
    iat_addr: AtomicUsize,
    original: AtomicUsize,
}

impl HookSlot {
    const fn new(target_name: &'static str, replacement: fn() -> usize) -> Self {
        Self {
            target_name,
            replacement,
            iat_addr: AtomicUsize::new(0),
            original: AtomicUsize::new(0),
        }
    }
}

fn addr_startup_w() -> usize {
    hook_get_startup_info_w as *const () as usize
}
fn addr_startup_a() -> usize {
    hook_get_startup_info_a as *const () as usize
}
fn addr_cmdline_w() -> usize {
    hook_get_command_line_w as *const () as usize
}
fn addr_cmdline_a() -> usize {
    hook_get_command_line_a as *const () as usize
}
fn addr_systime() -> usize {
    hook_get_system_time_as_file_time as *const () as usize
}
fn addr_ver_size_w() -> usize {
    hook_get_file_version_info_size_w as *const () as usize
}
fn addr_ver_size_a() -> usize {
    hook_get_file_version_info_size_a as *const () as usize
}

const SLOT_STARTUP_W: usize = 0;
const SLOT_STARTUP_A: usize = 1;
const SLOT_CMDLINE_W: usize = 2;
const SLOT_CMDLINE_A: usize = 3;
const SLOT_SYSTIME: usize = 4;
const SLOT_VER_SIZE_W: usize = 5;
const SLOT_VER_SIZE_A: usize = 6;

static HOOK_SLOTS: [HookSlot; 7] = [
    HookSlot::new("GetStartupInfoW", addr_startup_w),
    HookSlot::new("GetStartupInfoA", addr_startup_a),
    HookSlot::new("GetCommandLineW", addr_cmdline_w),
    HookSlot::new("GetCommandLineA", addr_cmdline_a),
    HookSlot::new("GetSystemTimeAsFileTime", addr_systime),
    HookSlot::new("GetFileVersionInfoSizeW", addr_ver_size_w),
    HookSlot::new("GetFileVersionInfoSizeA", addr_ver_size_a),
];

/// Entry point invoked from the assembly `DllMain` trampoline.
///
/// Only performs Loader-Lock-safe work: `DisableThreadLibraryCalls` and lightweight
/// in-memory PE64 IAT patching on the host executable image. Never loads DLLs here.
#[cfg_attr(test, allow(dead_code))]
pub(crate) unsafe extern "system" fn dll_main_impl(
    hinst: HMODULE,
    reason: u32,
    _reserved: *mut c_void,
) -> windows::core::BOOL {
    const DLL_PROCESS_ATTACH: u32 = 1;
    if reason == DLL_PROCESS_ATTACH {
        PROXY_HMODULE.store(hinst.0 as usize, Ordering::Release);
        // SAFETY: `hinst` is a valid HMODULE supplied by the Windows loader.
        let _ = unsafe { DisableThreadLibraryCalls(hinst) };
        // SAFETY: Pure in-memory PE64 header + IAT scan of the already-mapped host EXE.
        unsafe { install_exe_iat_hooks() };
    }
    windows::core::BOOL::from(true)
}

/// Ensures `fablex_core.dll` is loaded and `fablex_bootstrap()` executed exactly once
/// outside of the Windows Loader Lock.
pub(crate) fn ensure_core_bootstrapped() {
    if BOOTSTRAP_DONE.load(Ordering::Acquire) {
        return;
    }
    // SAFETY: GetCurrentThreadId has no preconditions and never acquires the loader lock.
    let current_tid = unsafe { GetCurrentThreadId() };
    if BOOTSTRAP_TID.load(Ordering::Acquire) == current_tid {
        return;
    }

    BOOTSTRAP_ONCE.call_once(|| {
        BOOTSTRAP_TID.store(current_tid, Ordering::Release);
        // SAFETY: Restore all patched host IAT slots before loading downstream modules.
        unsafe { restore_exe_iat_hooks() };

        // Pin this proxy DLL in memory so Windows never unloads it early.
        let mut pinned = HMODULE::default();
        // SAFETY: Pinning by function address within this module.
        let _ = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
                PCWSTR::from_raw(ensure_core_bootstrapped as *const () as *const u16),
                &mut pinned,
            )
        };

        // Load `<exe_dir>\FableExtMods\_bin\fablex_core.dll` (or proxy dir fallback).
        if CORE_HMODULE.load(Ordering::Acquire) == 0 {
            if let Some(core_mod) = load_core_library() {
                CORE_HMODULE.store(core_mod.0 as usize, Ordering::Release);
                // SAFETY: `core_mod` is a valid loaded module; query `fablex_bootstrap`.
                if let Some(proc_addr) = unsafe { GetProcAddress(core_mod, s!("fablex_bootstrap")) }
                {
                    // SAFETY: `fablex_bootstrap` uses the C ABI `extern "C" fn() -> i32`.
                    let bootstrap_fn = unsafe {
                        core::mem::transmute::<usize, unsafe extern "C" fn() -> i32>(
                            proc_addr as usize,
                        )
                    };
                    let _ = unsafe { bootstrap_fn() };
                }
            }
        }

        BOOTSTRAP_TID.store(0, Ordering::Release);
        BOOTSTRAP_DONE.store(true, Ordering::Release);
    });
}

/// Returns the loaded `HMODULE` of the upstream real/chained DLL for the active variant.
pub(crate) fn load_upstream_chain_module() -> Option<HMODULE> {
    static CHAIN_HMODULE: AtomicUsize = AtomicUsize::new(0);
    let cached = CHAIN_HMODULE.load(Ordering::Acquire);
    if cached != 0 {
        return Some(HMODULE(cached as *mut c_void));
    }

    let proxy_dir = proxy_module_dir();
    let sys_dir = system_directory()?;
    let candidates = proxy_chain_candidates(proxy_dir.as_deref(), &sys_dir, ProxyVariant::active());

    for candidate in candidates {
        let wide = to_wide_null(&candidate);
        // SAFETY: `wide` is NUL-terminated UTF-16.
        if let Ok(hmod) = unsafe { LoadLibraryW(PCWSTR::from_raw(wide.as_ptr())) } {
            let raw = hmod.0 as usize;
            // Avoid accidentally self-chaining if placed alongside another proxy name.
            if raw != 0 && raw != PROXY_HMODULE.load(Ordering::Acquire) {
                let _ = CHAIN_HMODULE.compare_exchange(0, raw, Ordering::AcqRel, Ordering::Acquire);
                return Some(HMODULE(CHAIN_HMODULE.load(Ordering::Acquire) as *mut c_void));
            }
        }
    }
    None
}

/// Resolves a named export on the upstream real/chained DLL.
pub(crate) fn resolve_upstream_export(name: &str) -> usize {
    let Some(hmod) = load_upstream_chain_module() else {
        return 0;
    };
    let Ok(cname) = std::ffi::CString::new(name) else {
        return 0;
    };
    // SAFETY: `hmod` is a loaded module handle and `cname` is a valid NUL-terminated C string.
    let proc_opt = unsafe { GetProcAddress(hmod, PCSTR::from_raw(cname.as_ptr().cast())) };
    proc_opt.map(|f| f as usize).unwrap_or(0)
}

fn load_core_library() -> Option<HMODULE> {
    let mut dirs = Vec::with_capacity(2);
    if let Some(exe_dir) = exe_module_dir() {
        dirs.push(exe_dir);
    }
    if let Some(proxy_dir) = proxy_module_dir() {
        if !dirs.iter().any(|d| d == &proxy_dir) {
            dirs.push(proxy_dir);
        }
    }
    for base in dirs {
        let candidate = core_dll_path(&base);
        let wide = to_wide_null(&candidate);
        // SAFETY: `wide` is NUL-terminated UTF-16 pointing to `FableExtMods\_bin\fablex_core.dll`.
        if let Ok(hmod) = unsafe { LoadLibraryW(PCWSTR::from_raw(wide.as_ptr())) } {
            if !hmod.is_invalid() {
                return Some(hmod);
            }
        }
    }
    None
}

fn module_dir(hmod: Option<HMODULE>) -> Option<PathBuf> {
    let mut buf = vec![0u16; 32_768];
    // SAFETY: `buf` is a writable UTF-16 slice with capacity 32768.
    let len = unsafe { GetModuleFileNameW(hmod, &mut buf) };
    if len == 0 {
        return None;
    }
    let path = PathBuf::from(OsString::from_wide(&buf[..len as usize]));
    path.parent().map(Path::to_path_buf)
}

fn exe_module_dir() -> Option<PathBuf> {
    module_dir(None)
}

fn proxy_module_dir() -> Option<PathBuf> {
    let raw = PROXY_HMODULE.load(Ordering::Acquire);
    if raw == 0 {
        return None;
    }
    module_dir(Some(HMODULE(raw as *mut c_void)))
}

fn system_directory() -> Option<PathBuf> {
    let mut buf = vec![0u16; MAX_PATH as usize + 64];
    // SAFETY: `buf` is valid writable storage for the Windows system directory path.
    let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) };
    if len == 0 || len as usize > buf.len() {
        return None;
    }
    Some(PathBuf::from(OsString::from_wide(&buf[..len as usize])))
}

fn to_wide_null(path: &Path) -> Vec<u16> {
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    wide
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ImageImportDescriptor {
    original_first_thunk: u32,
    time_date_stamp: u32,
    forwarder_chain: u32,
    name: u32,
    first_thunk: u32,
}

unsafe fn install_exe_iat_hooks() {
    // SAFETY: Passing NULL queries the main host executable module handle without loading.
    let Ok(exe_mod) = (unsafe { GetModuleHandleW(PCWSTR::null()) }) else {
        return;
    };
    let base = exe_mod.0 as usize;
    if base == 0 {
        return;
    }

    // SAFETY: Validating PE32+ DOS & NT headers within the mapped host executable.
    let Some((import_rva, import_size, image_size)) = (unsafe { locate_pe64_import_dir(base) })
    else {
        return;
    };
    if import_rva == 0 || import_size < core::mem::size_of::<ImageImportDescriptor>() as u32 {
        return;
    }

    let mut desc_rva = import_rva as usize;
    while desc_rva + core::mem::size_of::<ImageImportDescriptor>() <= image_size {
        // SAFETY: `desc_rva` is within `[0, image_size)` of the host executable image.
        let desc =
            unsafe { core::ptr::read_unaligned((base + desc_rva) as *const ImageImportDescriptor) };
        if desc.name == 0 && desc.first_thunk == 0 {
            break;
        }
        if desc.first_thunk != 0 && desc.name != 0 && (desc.name as usize) < image_size {
            let ilt_rva = if desc.original_first_thunk != 0 {
                desc.original_first_thunk as usize
            } else {
                desc.first_thunk as usize
            };
            let iat_rva = desc.first_thunk as usize;
            let mut idx = 0usize;
            while ilt_rva + idx * 8 + 8 <= image_size && iat_rva + idx * 8 + 8 <= image_size {
                // SAFETY: Reading aligned/unaligned 64-bit thunk entries within image bounds.
                let thunk =
                    unsafe { core::ptr::read_unaligned((base + ilt_rva + idx * 8) as *const u64) };
                if thunk == 0 {
                    break;
                }
                if (thunk & IMAGE_ORDINAL_FLAG64) == 0 {
                    let hint_rva = (thunk & 0xFFFF_FFFF) as usize;
                    if hint_rva + 3 < image_size {
                        // SAFETY: `hint_rva + 2` points at a NUL-terminated ASCII symbol name in PE import table.
                        if let Ok(sym) = unsafe {
                            CStr::from_ptr((base + hint_rva + 2) as *const core::ffi::c_char)
                        }
                        .to_str()
                        {
                            for slot in &HOOK_SLOTS {
                                if slot.target_name == sym
                                    && slot.iat_addr.load(Ordering::Acquire) == 0
                                {
                                    let iat_ptr = (base + iat_rva + idx * 8) as *mut usize;
                                    // SAFETY: `iat_ptr` lies inside the executable's `.idata` IAT.
                                    unsafe { patch_iat_slot(slot, iat_ptr) };
                                }
                            }
                        }
                    }
                }
                idx += 1;
            }
        }
        desc_rva += core::mem::size_of::<ImageImportDescriptor>();
    }
}

unsafe fn locate_pe64_import_dir(base: usize) -> Option<(u32, u32, usize)> {
    // SAFETY: Caller passes a valid mapped PE image base address.
    let e_magic = unsafe { core::ptr::read_unaligned(base as *const u16) };
    if e_magic != IMAGE_DOS_SIGNATURE {
        return None;
    }
    // SAFETY: DOS header offset 0x3C contains `e_lfanew`.
    let e_lfanew = unsafe { core::ptr::read_unaligned((base + 0x3C) as *const i32) };
    if e_lfanew <= 0 || e_lfanew > 0x0010_0000 {
        return None;
    }
    let nt = base + e_lfanew as usize;
    // SAFETY: Reading PE signature, OptionalHeader.Magic, SizeOfImage, NumberOfRvaAndSizes, DataDirectory[1].
    let sig = unsafe { core::ptr::read_unaligned(nt as *const u32) };
    if sig != IMAGE_NT_SIGNATURE {
        return None;
    }
    let opt = nt + 24;
    // SAFETY: Reading OptionalHeader64 fields at documented PE32+ offsets.
    let magic = unsafe { core::ptr::read_unaligned(opt as *const u16) };
    if magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC {
        return None;
    }
    // SAFETY: PE32+ SizeOfImage is at OptionalHeader + 56; NumberOfRvaAndSizes at +108; DataDirectory[1] at +120.
    let size_of_image = unsafe { core::ptr::read_unaligned((opt + 56) as *const u32) } as usize;
    let num_dirs = unsafe { core::ptr::read_unaligned((opt + 108) as *const u32) };
    if num_dirs < 2 || size_of_image < 0x100 {
        return None;
    }
    let import_rva = unsafe { core::ptr::read_unaligned((opt + 112 + 8) as *const u32) };
    let import_size = unsafe { core::ptr::read_unaligned((opt + 112 + 12) as *const u32) };
    Some((import_rva, import_size, size_of_image))
}

unsafe fn patch_iat_slot(slot: &HookSlot, iat_ptr: *mut usize) {
    let mut old_prot = PAGE_PROTECTION_FLAGS(0);
    // SAFETY: Temporarily make the 8-byte IAT entry writable so we can install the hook pointer.
    if unsafe {
        VirtualProtect(
            iat_ptr.cast(),
            core::mem::size_of::<usize>(),
            PAGE_READWRITE,
            &mut old_prot,
        )
    }
    .is_err()
    {
        return;
    }

    // SAFETY: `iat_ptr` is now writable and valid inside the host image IAT.
    let orig = unsafe { core::ptr::read_volatile(iat_ptr) };
    let replacement_addr = (slot.replacement)();
    if orig != 0 && orig != replacement_addr {
        slot.original.store(orig, Ordering::Release);
        slot.iat_addr.store(iat_ptr as usize, Ordering::Release);
        // SAFETY: Writing our detour pointer into the IAT slot.
        unsafe { core::ptr::write_volatile(iat_ptr, replacement_addr) };
    }

    let mut unused = PAGE_PROTECTION_FLAGS(0);
    // SAFETY: Restore previous page protection flags on the IAT page.
    let _ = unsafe {
        VirtualProtect(
            iat_ptr.cast(),
            core::mem::size_of::<usize>(),
            old_prot,
            &mut unused,
        )
    };
}

unsafe fn restore_exe_iat_hooks() {
    for slot in &HOOK_SLOTS {
        let addr = slot.iat_addr.load(Ordering::Acquire);
        let orig = slot.original.load(Ordering::Acquire);
        if addr == 0 || orig == 0 {
            continue;
        }
        let iat_ptr = addr as *mut usize;
        let mut old_prot = PAGE_PROTECTION_FLAGS(0);
        // SAFETY: Restore the original IAT slot outside Loader Lock before loading `fablex_core.dll`.
        if unsafe {
            VirtualProtect(
                iat_ptr.cast(),
                core::mem::size_of::<usize>(),
                PAGE_READWRITE,
                &mut old_prot,
            )
        }
        .is_ok()
        {
            // SAFETY: Restoring original import address into host IAT.
            unsafe { core::ptr::write_volatile(iat_ptr, orig) };
            let mut unused = PAGE_PROTECTION_FLAGS(0);
            // SAFETY: Restoring IAT page protection.
            let _ = unsafe {
                VirtualProtect(
                    iat_ptr.cast(),
                    core::mem::size_of::<usize>(),
                    old_prot,
                    &mut unused,
                )
            };
        }
    }
}

unsafe extern "system" fn hook_get_startup_info_w(startup_info: *mut c_void) {
    ensure_core_bootstrapped();
    let orig = HOOK_SLOTS[SLOT_STARTUP_W].original.load(Ordering::Acquire);
    if orig != 0 {
        // SAFETY: Calling the saved original `GetStartupInfoW` pointer with identical ABI.
        let func =
            unsafe { core::mem::transmute::<usize, unsafe extern "system" fn(*mut c_void)>(orig) };
        unsafe { func(startup_info) };
    }
}

unsafe extern "system" fn hook_get_startup_info_a(startup_info: *mut c_void) {
    ensure_core_bootstrapped();
    let orig = HOOK_SLOTS[SLOT_STARTUP_A].original.load(Ordering::Acquire);
    if orig != 0 {
        // SAFETY: Calling the saved original `GetStartupInfoA` pointer with identical ABI.
        let func =
            unsafe { core::mem::transmute::<usize, unsafe extern "system" fn(*mut c_void)>(orig) };
        unsafe { func(startup_info) };
    }
}

unsafe extern "system" fn hook_get_command_line_w() -> *mut c_void {
    ensure_core_bootstrapped();
    let orig = HOOK_SLOTS[SLOT_CMDLINE_W].original.load(Ordering::Acquire);
    if orig != 0 {
        // SAFETY: Calling the saved original `GetCommandLineW` pointer with identical ABI.
        let func = unsafe {
            core::mem::transmute::<usize, unsafe extern "system" fn() -> *mut c_void>(orig)
        };
        return unsafe { func() };
    }
    core::ptr::null_mut()
}

unsafe extern "system" fn hook_get_command_line_a() -> *mut c_void {
    ensure_core_bootstrapped();
    let orig = HOOK_SLOTS[SLOT_CMDLINE_A].original.load(Ordering::Acquire);
    if orig != 0 {
        // SAFETY: Calling the saved original `GetCommandLineA` pointer with identical ABI.
        let func = unsafe {
            core::mem::transmute::<usize, unsafe extern "system" fn() -> *mut c_void>(orig)
        };
        return unsafe { func() };
    }
    core::ptr::null_mut()
}

unsafe extern "system" fn hook_get_system_time_as_file_time(file_time: *mut c_void) {
    ensure_core_bootstrapped();
    let orig = HOOK_SLOTS[SLOT_SYSTIME].original.load(Ordering::Acquire);
    if orig != 0 {
        // SAFETY: Calling the saved original `GetSystemTimeAsFileTime` pointer with identical ABI.
        let func =
            unsafe { core::mem::transmute::<usize, unsafe extern "system" fn(*mut c_void)>(orig) };
        unsafe { func(file_time) };
    }
}

unsafe extern "system" fn hook_get_file_version_info_size_w(
    filename: *const c_void,
    handle: *mut u32,
) -> u32 {
    ensure_core_bootstrapped();
    let orig = HOOK_SLOTS[SLOT_VER_SIZE_W].original.load(Ordering::Acquire);
    if orig != 0 {
        // SAFETY: Calling the saved original `GetFileVersionInfoSizeW` pointer with identical ABI.
        let func = unsafe {
            core::mem::transmute::<usize, unsafe extern "system" fn(*const c_void, *mut u32) -> u32>(
                orig,
            )
        };
        return unsafe { func(filename, handle) };
    }
    0
}

unsafe extern "system" fn hook_get_file_version_info_size_a(
    filename: *const c_void,
    handle: *mut u32,
) -> u32 {
    ensure_core_bootstrapped();
    let orig = HOOK_SLOTS[SLOT_VER_SIZE_A].original.load(Ordering::Acquire);
    if orig != 0 {
        // SAFETY: Calling the saved original `GetFileVersionInfoSizeA` pointer with identical ABI.
        let func = unsafe {
            core::mem::transmute::<usize, unsafe extern "system" fn(*const c_void, *mut u32) -> u32>(
                orig,
            )
        };
        return unsafe { func(filename, handle) };
    }
    0
}
