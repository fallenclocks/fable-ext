//! PE executable memory signature scanning and loaded module / Streamline enumeration.

#![allow(unsafe_code)]

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use fablex_bridge_api::pattern::MAX_REPORTED_MATCHES;
use fablex_bridge_api::{BridgeError, BridgeResult, BytePattern};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HANDLE, HMODULE};
use windows::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW, GET_MODULE_HANDLE_EX_FLAG_PIN,
};
use windows::Win32::System::Memory::{
    VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_EXECUTE, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY,
};
use windows::Win32::System::ProcessStatus::{EnumProcessModules, GetModuleBaseNameW};
use windows::Win32::System::Threading::GetCurrentProcess;

use crate::recon::ReconLogger;

const IMAGE_DOS_SIGNATURE: u16 = 0x5A4D;
const IMAGE_NT_SIGNATURE: u32 = 0x0000_4550;

/// Inspects currently loaded modules in the host process, checks for NVIDIA Streamline
/// (`sl.interposer.dll`), DirectStorage (`dstorage.dll` / `dstoragecore.dll`), and Steamworks
/// (`steam_api64.dll`), and records observations into `recon`.
pub(crate) fn scan_loaded_modules(recon: &ReconLogger) -> (Vec<String>, bool) {
    let mut names = Vec::new();
    let mut has_streamline = false;

    // SAFETY: `GetCurrentProcess` returns a pseudo-handle valid for the current process.
    let proc_handle: HANDLE = unsafe { GetCurrentProcess() };
    let mut needed = 0u32;
    let mut modules = vec![HMODULE::default(); 512];
    let cb = (modules.len() * core::mem::size_of::<HMODULE>()) as u32;

    // SAFETY: `modules` buffer is properly sized for `EnumProcessModules`.
    if unsafe { EnumProcessModules(proc_handle, modules.as_mut_ptr(), cb, &mut needed) }.is_ok() {
        let count = (needed as usize / core::mem::size_of::<HMODULE>()).min(modules.len());
        let mut name_buf = [0u16; 260];
        for &hmod in &modules[..count] {
            if hmod.is_invalid() {
                continue;
            }
            // SAFETY: Valid module handle and writable UTF-16 slice.
            let len = unsafe { GetModuleBaseNameW(proc_handle, Some(hmod), &mut name_buf) };
            if len > 0 {
                let s = OsString::from_wide(&name_buf[..len as usize])
                    .to_string_lossy()
                    .into_owned();
                if s.eq_ignore_ascii_case("sl.interposer.dll") {
                    has_streamline = true;
                }
                recon.record_module(&s);
                names.push(s);
            }
        }
    }

    (names, has_streamline)
}

/// Safely reads the host executable file from disk via `std::env::current_exe()` and parses
/// its PE32+ static import directory into `recon`.
pub(crate) fn scan_main_module_imports(recon: &ReconLogger) {
    let Ok(exe_path) = std::env::current_exe() else {
        return;
    };
    if let Some(exe_name) = exe_path.file_name().and_then(|n| n.to_str()) {
        recon.record_host_executable(exe_name);
    }
    if let Ok(bytes) = std::fs::read(&exe_path) {
        if let Some(table) = crate::pe_imports::parse_pe64_imports_from_file_bytes(&bytes) {
            recon.record_pe_imports(table.imports);
        }
    }
}

/// Scans executable committed pages of the main host executable image for `pattern`.
///
/// The pattern must match exactly once across every executable region of the image:
/// no match returns `FX-E302` and more than one match returns `FX-E303`, so a pattern
/// that became ambiguous after a game patch never resolves to the wrong function.
pub(crate) fn scan_main_module_signature(pattern: &BytePattern) -> BridgeResult<usize> {
    let unresolved = || BridgeError::SignatureUnresolved {
        pattern: pattern.to_string(),
    };
    if pattern.is_empty() {
        return Err(unresolved());
    }

    // SAFETY: Passing NULL retrieves the base handle of the host executable.
    let Ok(exe_mod) = (unsafe { GetModuleHandleW(PCWSTR::null()) }) else {
        return Err(unresolved());
    };
    let base = exe_mod.0 as usize;
    if base == 0 {
        return Err(unresolved());
    }

    let size_of_image = unsafe { read_pe_image_size(base) }.ok_or_else(unresolved)?;
    let end = base.saturating_add(size_of_image);
    let mut cursor = base;
    let mut hits: Vec<usize> = Vec::new();

    while cursor < end && hits.len() < MAX_REPORTED_MATCHES {
        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: Querying virtual memory attributes of the mapped host image.
        let queried = unsafe {
            VirtualQuery(
                Some(cursor as *const core::ffi::c_void),
                &mut mbi,
                core::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if queried == 0 || mbi.RegionSize == 0 {
            break;
        }
        let region_start = mbi.BaseAddress as usize;
        let region_end = region_start.saturating_add(mbi.RegionSize).min(end);
        let is_exec = mbi.State == MEM_COMMIT
            && matches!(
                mbi.Protect,
                PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY
            );

        if is_exec && region_end > region_start {
            let len = region_end - region_start;
            // SAFETY: Region is committed executable memory within the host EXE image bounds.
            let slice = unsafe { core::slice::from_raw_parts(region_start as *const u8, len) };
            match pattern.scan_unique(slice) {
                Ok(rel) => hits.push(region_start + rel),
                Err(BridgeError::SignatureAmbiguous { offsets, .. }) => {
                    hits.extend(offsets.into_iter().map(|rel| region_start + rel));
                }
                Err(_) => {}
            }
        }

        if region_end <= cursor {
            break;
        }
        cursor = region_end;
    }

    match hits.as_slice() {
        [] => Err(unresolved()),
        [only] => Ok(*only),
        _ => {
            hits.truncate(MAX_REPORTED_MATCHES);
            Err(BridgeError::SignatureAmbiguous {
                pattern: pattern.to_string(),
                offsets: hits,
            })
        }
    }
}

unsafe fn read_pe_image_size(base: usize) -> Option<usize> {
    // SAFETY: Caller provides base address returned by `GetModuleHandleW(None)`.
    let e_magic = unsafe { core::ptr::read_unaligned(base as *const u16) };
    if e_magic != IMAGE_DOS_SIGNATURE {
        return None;
    }
    // SAFETY: DOS `e_lfanew` is at offset 0x3C.
    let lfanew = unsafe { core::ptr::read_unaligned((base + 0x3C) as *const i32) };
    if lfanew <= 0 || lfanew > 0x0010_0000 {
        return None;
    }
    let nt = base + lfanew as usize;
    // SAFETY: PE signature at NT+0, OptionalHeader.SizeOfImage at NT+24+56 = NT+80.
    let sig = unsafe { core::ptr::read_unaligned(nt as *const u32) };
    if sig != IMAGE_NT_SIGNATURE {
        return None;
    }
    let img_size = unsafe { core::ptr::read_unaligned((nt + 24 + 56) as *const u32) } as usize;
    (img_size >= 0x1000).then_some(img_size)
}

/// Copies the main executable's mapped image (`SizeOfImage` bytes from its load base)
/// for the address library resolver. Regions that are not committed and readable
/// are left zero-filled, so guard or no-access pages never fault.
pub(crate) fn copy_main_module_image() -> Option<(Vec<u8>, u64)> {
    // SAFETY: Passing NULL retrieves the base handle of the host executable.
    let exe_mod = unsafe { GetModuleHandleW(PCWSTR::null()) }.ok()?;
    // SAFETY: The main module stays loaded.
    unsafe { copy_module_image(exe_mod) }
}

/// The game's EXE, and then every library loaded from `game_dir` but not from `mods_dir`.
pub(crate) fn for_each_game_module(
    game_dir: Option<&Path>,
    mods_dir: &Path,
    visit: &mut dyn FnMut(&str, &[u8], u64),
) {
    if let Some((image, base)) = copy_main_module_image() {
        visit("the game's EXE", &image, base);
    }
    let Some(game_dir) = game_dir else {
        return;
    };
    for (module, file) in loaded_libraries() {
        if !is_inside(&file, game_dir) || is_inside(&file, mods_dir) {
            continue;
        }
        // SAFETY: Loaded a moment ago. A library the game unloads right now is skipped below
        // only if its header is gone, which start-up, the only caller, does not run into.
        if let Some((image, base)) = unsafe { copy_module_image(module) } {
            let short = file.file_name().unwrap_or_default().to_string_lossy();
            visit(&short, &image, base);
        }
    }
}

/// The loaded library called `name`, unless it is under one of the folders in `skip`: its image,
/// load base and file. If there are several, the one under `prefer` is taken.
/// It stays loaded from here on, because hooks and addresses in it must stay valid.
pub(crate) fn copy_library(
    prefer: Option<&Path>,
    skip: &[&Path],
    name: &str,
) -> Option<(Vec<u8>, u64, PathBuf)> {
    let (_, file) = loaded_libraries()
        .into_iter()
        .filter(|(_, file)| {
            file.file_name()
                .is_some_and(|f| f.to_string_lossy().to_lowercase() == name)
                && !skip.iter().any(|dir| is_inside(file, dir))
        })
        .min_by_key(|(_, file)| !prefer.is_some_and(|dir| is_inside(file, dir)))?;
    let path: Vec<u16> = file.as_os_str().encode_wide().chain([0]).collect();
    let mut module = HMODULE::default();
    // SAFETY: `path` ends with a zero, and `module` is writable.
    unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_PIN,
            PCWSTR(path.as_ptr()),
            &mut module,
        )
    }
    .ok()?;
    // SAFETY: The call above keeps the module loaded.
    let (image, base) = unsafe { copy_module_image(module) }?;
    Some((image, base, file))
}

/// `true` when `file` is somewhere under `dir`.
fn is_inside(file: &Path, dir: &Path) -> bool {
    // Windows gives the paths of modules in the case of the call that loaded them.
    let plain = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
    plain(file)
        .strip_prefix(plain(dir).trim_end_matches('\\'))
        .is_some_and(|rest| rest.starts_with('\\'))
}

/// Every library of this process, with its file.
fn loaded_libraries() -> Vec<(HMODULE, PathBuf)> {
    // SAFETY: A pseudo-handle for this process.
    let process = unsafe { GetCurrentProcess() };
    let mut modules = vec![HMODULE::default(); 1024];
    let size = core::mem::size_of_val(modules.as_slice()) as u32;
    let mut needed = 0u32;
    // SAFETY: `modules` is writable for `size` bytes.
    if unsafe { EnumProcessModules(process, modules.as_mut_ptr(), size, &mut needed) }.is_err() {
        return Vec::new();
    }
    modules.truncate(needed as usize / core::mem::size_of::<HMODULE>());
    let mut found = Vec::new();
    // The first one is the EXE.
    for module in modules.into_iter().skip(1) {
        let mut buf = [0u16; 1024];
        // SAFETY: `module` is a loaded module and `buf` is writable.
        let len = unsafe { GetModuleFileNameW(Some(module), &mut buf) } as usize;
        if len != 0 {
            found.push((module, PathBuf::from(OsString::from_wide(&buf[..len]))));
        }
    }
    found
}

/// Copies a loaded module, leaving what cannot be read as zeros.
///
/// # Safety
/// `module` must stay loaded during the call.
unsafe fn copy_module_image(module: HMODULE) -> Option<(Vec<u8>, u64)> {
    use windows::Win32::System::Memory::{
        PAGE_GUARD, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOPY,
    };

    let base = module.0 as usize;
    if base == 0 {
        return None;
    }
    // SAFETY: `base` is a loaded module.
    let size = unsafe { read_pe_image_size(base) }?;
    let mut out = vec![0u8; size];
    let end = base.saturating_add(size);
    let mut cursor = base;
    while cursor < end {
        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: Querying attributes of the mapped host image.
        let queried = unsafe {
            VirtualQuery(
                Some(cursor as *const core::ffi::c_void),
                &mut mbi,
                core::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if queried == 0 || mbi.RegionSize == 0 {
            break;
        }
        let region_start = (mbi.BaseAddress as usize).max(base);
        let region_end = (mbi.BaseAddress as usize)
            .saturating_add(mbi.RegionSize)
            .min(end);
        let readable = mbi.State == MEM_COMMIT
            && (mbi.Protect.0 & (PAGE_GUARD.0 | PAGE_NOACCESS.0)) == 0
            && (mbi.Protect.0
                & (PAGE_READONLY.0
                    | PAGE_READWRITE.0
                    | PAGE_WRITECOPY.0
                    | PAGE_EXECUTE_READ.0
                    | PAGE_EXECUTE_READWRITE.0
                    | PAGE_EXECUTE_WRITECOPY.0))
                != 0;
        if readable && region_end > region_start {
            // SAFETY: Committed, readable region inside the image bounds.
            let src = unsafe {
                core::slice::from_raw_parts(region_start as *const u8, region_end - region_start)
            };
            out[region_start - base..region_end - base].copy_from_slice(src);
        }
        if region_end <= cursor {
            break;
        }
        cursor = region_end;
    }
    Some((out, base as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_loaded_library_by_name_wherever_it_is() {
        // This library of Windows is always loaded. Here Windows' folder is not skipped.
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let elsewhere = Path::new("C:\\game\\bin");
        let (image, base, file) =
            copy_library(Some(elsewhere), &[elsewhere], "kernel32.dll").expect("it is loaded");
        assert_eq!(&image[..2], b"MZ");
        // SAFETY: Only asks for the address of a loaded module.
        let module = unsafe { GetModuleHandleW(windows::core::w!("kernel32.dll")) }.unwrap();
        assert_eq!(base, module.0 as u64);
        assert!(file.is_file());

        assert!(copy_library(None, &[], "not-loaded.dll").is_none());
        assert!(copy_library(None, &[&system], "kernel32.dll").is_none());
    }

    #[test]
    fn a_folder_with_a_similar_name_is_another_folder() {
        let file = Path::new("C:\\Games\\One\\Bin\\core.dll");
        assert!(is_inside(file, Path::new("c:/games/one")));
        assert!(is_inside(file, Path::new("C:\\Games\\One\\")));
        assert!(!is_inside(file, Path::new("C:\\Games\\On")));
    }
}
