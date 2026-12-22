//! Recon mode's hooks on the file functions that FableExt does not redirect.
//!
//! The hooks count calls and pass them on unchanged. Both runtimes use them. Without recon
//! mode, none of these functions is hooked.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use minhook::MinHook;
use windows::core::{s, w, BOOL, PCSTR, PCWSTR};
use windows::Win32::Foundation::{GetLastError, SetLastError, HANDLE};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

use super::hooks::pcwstr_as_slice;
use crate::recon::ReconLogger;
use crate::unwatched_files::UnwatchedFunction;
use crate::vfs::{InHookGuard, VfsOverrideTable};

struct Context {
    recon: Arc<ReconLogger>,
    vfs: Arc<VfsOverrideTable>,
}

static CONTEXT: OnceLock<Context> = OnceLock::new();

/// The original functions, indexed by [`UnwatchedFunction`].
static ORIGINALS: [AtomicUsize; UnwatchedFunction::ALL.len()] =
    [const { AtomicUsize::new(0) }; UnwatchedFunction::ALL.len()];

/// Hooks the functions once per process, if recon mode is on.
pub(super) fn install_once(recon: &Arc<ReconLogger>, vfs: &Arc<VfsOverrideTable>) {
    if !recon.is_enabled() {
        return;
    }
    let context = Context {
        recon: Arc::clone(recon),
        vfs: Arc::clone(vfs),
    };
    if CONTEXT.set(context).is_err() {
        return;
    }
    for function in UnwatchedFunction::ALL {
        match hook(function) {
            Ok(()) => recon.watch_file_function(function),
            Err(why) => {
                recon.record_vfs(format!("{} is not counted: {why}", function.name()));
            }
        }
    }
}

fn hook(function: UnwatchedFunction) -> Result<(), String> {
    let (name, detour) = match function {
        UnwatchedFunction::CreateFile2 => (s!("CreateFile2"), create_file2 as *mut c_void),
        UnwatchedFunction::GetFileAttributesExW => (
            s!("GetFileAttributesExW"),
            get_file_attributes_ex_w as *mut c_void,
        ),
        UnwatchedFunction::GetFileAttributesW => (
            s!("GetFileAttributesW"),
            get_file_attributes_w as *mut c_void,
        ),
        UnwatchedFunction::FindFirstFileExW => {
            (s!("FindFirstFileExW"), find_first_file_ex_w as *mut c_void)
        }
    };
    let target = file_function(name).ok_or("this Windows does not have it")?;
    // SAFETY: `target` is the exported function, and `detour` has its signature.
    let original = unsafe { MinHook::create_hook(target, detour) }.map_err(|e| format!("{e:?}"))?;
    ORIGINALS[function as usize].store(original as usize, Ordering::Release);
    // SAFETY: the hook was created above, and the detour can find the original.
    unsafe { MinHook::enable_hook(target) }.map_err(|e| format!("{e:?}"))
}

fn file_function(name: PCSTR) -> Option<*mut c_void> {
    [w!("kernelbase.dll"), w!("kernel32.dll")]
        .into_iter()
        .find_map(|dll| {
            // SAFETY: both DLLs stay loaded, and the names end with NUL.
            unsafe { GetProcAddress(GetModuleHandleW(dll).ok()?, name) }
        })
        .map(|function| function as *mut c_void)
}

/// Counts the call and returns the address of the original function.
///
/// # Safety
///
/// `path` must be null or point to text that ends with NUL.
unsafe fn count(function: UnwatchedFunction, path: PCWSTR) -> usize {
    // The game may look at the last error after a call that succeeds, so it must not change.
    // SAFETY: neither function has requirements.
    let last_error = unsafe { GetLastError() };
    // FableExt's own file work is not the game's. The guard ends before the original runs,
    // because on Wine CreateFile2 calls CreateFileW, which FableExt redirects.
    if let (Some(_guard), Some(context)) = (InHookGuard::try_enter(), CONTEXT.get()) {
        // SAFETY: as the caller promises.
        if let Some(path) = unsafe { pcwstr_as_slice(path) } {
            context
                .recon
                .record_unwatched_file(function, path, &context.vfs);
        }
    }
    // SAFETY: as above.
    unsafe { SetLastError(last_error) };
    ORIGINALS[function as usize].load(Ordering::Acquire)
}

type CreateFile2Fn = unsafe extern "system" fn(PCWSTR, u32, u32, u32, *const c_void) -> HANDLE;
type GetFileAttributesExWFn = unsafe extern "system" fn(PCWSTR, i32, *mut c_void) -> BOOL;
type GetFileAttributesWFn = unsafe extern "system" fn(PCWSTR) -> u32;
type FindFirstFileExWFn =
    unsafe extern "system" fn(PCWSTR, i32, *mut c_void, i32, *const c_void, u32) -> HANDLE;

unsafe extern "system" fn create_file2(
    path: PCWSTR,
    access: u32,
    share_mode: u32,
    disposition: u32,
    parameters: *const c_void,
) -> HANDLE {
    // SAFETY: the arguments are the game's, and the address is that of the original.
    unsafe {
        let original = count(UnwatchedFunction::CreateFile2, path);
        let original = core::mem::transmute::<usize, CreateFile2Fn>(original);
        original(path, access, share_mode, disposition, parameters)
    }
}

unsafe extern "system" fn get_file_attributes_ex_w(
    path: PCWSTR,
    level: i32,
    info: *mut c_void,
) -> BOOL {
    // SAFETY: the arguments are the game's, and the address is that of the original.
    unsafe {
        let original = count(UnwatchedFunction::GetFileAttributesExW, path);
        let original = core::mem::transmute::<usize, GetFileAttributesExWFn>(original);
        original(path, level, info)
    }
}

unsafe extern "system" fn get_file_attributes_w(path: PCWSTR) -> u32 {
    // SAFETY: the argument is the game's, and the address is that of the original.
    unsafe {
        let original = count(UnwatchedFunction::GetFileAttributesW, path);
        let original = core::mem::transmute::<usize, GetFileAttributesWFn>(original);
        original(path)
    }
}

unsafe extern "system" fn find_first_file_ex_w(
    path: PCWSTR,
    info_level: i32,
    data: *mut c_void,
    search: i32,
    filter: *const c_void,
    flags: u32,
) -> HANDLE {
    // SAFETY: the arguments are the game's, and the address is that of the original.
    unsafe {
        let original = count(UnwatchedFunction::FindFirstFileExW, path);
        let original = core::mem::transmute::<usize, FindFirstFileExWFn>(original);
        original(path, info_level, data, search, filter, flags)
    }
}
