//! Sends replaced or removed mod folders to the Windows Recycle Bin (`#286`), with a
//! clean filesystem removal fallback on non-Windows platforms.

use std::fs;
use std::path::Path;

use crate::error::InstallError;

/// Moves `path` to the Windows Recycle Bin (so an accidental update/remove can be undone).
///
/// On non-Windows platforms (Linux/macOS CI), removes the directory cleanly.
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn move_to_recycle_bin(path: &Path) -> Result<(), InstallError> {
    use std::os::windows::ffi::OsStrExt;

    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::{
        SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE,
        SHFILEOPSTRUCTW,
    };

    if !path.exists() {
        return Ok(());
    }

    // SHFileOperationW requires an absolute path without the `\\?\` verbatim prefix and a
    // double-NUL-terminated UTF-16 list.
    let abs = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let cleaned = if let Some(s) = abs.to_str() {
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            std::path::PathBuf::from(format!(r"\\{rest}"))
        } else if let Some(rest) = s.strip_prefix(r"\\?\") {
            std::path::PathBuf::from(rest)
        } else {
            abs
        }
    } else {
        abs
    };

    let mut wide: Vec<u16> = cleaned.as_os_str().encode_wide().collect();
    wide.push(0);
    wide.push(0);

    let mut op = SHFILEOPSTRUCTW {
        hwnd: Default::default(),
        wFunc: FO_DELETE,
        pFrom: PCWSTR(wide.as_ptr()),
        pTo: PCWSTR::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        fAnyOperationsAborted: Default::default(),
        hNameMappings: core::ptr::null_mut(),
        lpszProgressTitle: PCWSTR::null(),
    };

    // SAFETY: `wide` is a valid double-NUL-terminated UTF-16 string alive across the call.
    let rc = unsafe { SHFileOperationW(&mut op) };
    if rc == 0 && !op.fAnyOperationsAborted.as_bool() && !path.exists() {
        return Ok(());
    }

    // Some temp drives / virtual volumes have no Recycle Bin; fall back to normal removal so
    // CI and RAM disks never fail.
    if path.is_dir() {
        fs::remove_dir_all(path).map_err(|e| InstallError::io(path, e))
    } else {
        fs::remove_file(path).map_err(|e| InstallError::io(path, e))
    }
}

/// Removes `path` on non-Windows platforms.
#[cfg(not(windows))]
pub fn move_to_recycle_bin(path: &Path) -> Result<(), InstallError> {
    if !path.exists() {
        return Ok(());
    }
    if path.is_dir() {
        fs::remove_dir_all(path).map_err(|e| InstallError::io(path, e))
    } else {
        fs::remove_file(path).map_err(|e| InstallError::io(path, e))
    }
}
