//! The Windows calls behind the app: single instance, file pickers, Explorer, the Recycle Bin,
//! the running-game check and the system fonts.

use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{FontData, FontDefinitions, FontFamily};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_SHARING_VIOLATION,
    ERROR_USER_MAPPED_FILE, HANDLE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, IShellItem, SHFileOperationW, ShellExecuteW, FOF_ALLOWUNDO,
    FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM,
    FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FO_DELETE, SHFILEOPSTRUCTW, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOWNORMAL,
};

use crate::app::AppPlatform;

/// The real Windows shell.
#[derive(Debug, Default)]
pub struct WinShell;

impl AppPlatform for WinShell {
    fn pick_mod_archive(&mut self) -> Option<PathBuf> {
        run_file_dialog(false)
    }

    fn pick_mod_folder(&mut self) -> Option<PathBuf> {
        run_file_dialog(true)
    }

    fn open_local_path(&mut self, path: &Path) -> Result<(), String> {
        open_local_path(path)
    }

    fn is_game_running(&self, mods_dir: &Path) -> bool {
        is_game_running(mods_dir)
    }

    fn recycle(&self, path: &Path) -> Result<(), String> {
        recycle(path)
    }
}

/// `true` while a process has `_bin/fablex_core.dll` loaded: Windows refuses write access to a
/// loaded DLL. This needs nothing from the runtime, so it works with any FableExt version, and a
/// crashed game never leaves a stale lock behind. Opening for writing changes nothing on disk.
#[must_use]
pub fn is_game_running(mods_dir: &Path) -> bool {
    let core = mods_dir.join("_bin").join("fablex_core.dll");
    match fs::OpenOptions::new().write(true).open(core) {
        Ok(_) => false,
        Err(e) => e.raw_os_error().is_some_and(|code| {
            code == ERROR_SHARING_VIOLATION.0 as i32 || code == ERROR_USER_MAPPED_FILE.0 as i32
        }),
    }
}

/// Moves a folder to the Recycle Bin.
#[allow(unsafe_code)]
pub fn recycle(path: &Path) -> Result<(), String> {
    // The shell needs a full path without the `\\?\` prefix that `canonicalize` adds.
    let full =
        std::path::absolute(path).map_err(|e| format!("Could not find {}: {e}", path.display()))?;
    let mut from = to_wide_null(full.as_os_str());
    from.push(0);
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        ..Default::default()
    };
    // SAFETY: `from` is a double-NUL-terminated UTF-16 list that outlives the call.
    let code = unsafe { SHFileOperationW(&mut op) };
    if code == 0 && !op.fAnyOperationsAborted.as_bool() && !full.exists() {
        Ok(())
    } else {
        Err(format!(
            "Windows could not move {} to the Recycle Bin (error {code}). Close any program that \
             has its files open, then try again.",
            full.display()
        ))
    }
}

fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Guard holding the single-instance Win32 mutex (`Local\FableExtModsApp`).
#[derive(Debug)]
pub struct SingleInstanceGuard {
    handle: HANDLE,
}

impl SingleInstanceGuard {
    /// Acquires the named single-instance mutex. Returns `None` if another instance is already
    /// running (and attempts to bring that existing window to the foreground).
    #[allow(unsafe_code)]
    #[must_use]
    pub fn try_acquire() -> Option<Self> {
        let name = to_wide_null(OsStr::new("Local\\FableExtModsApp"));
        // SAFETY: `name` is a valid NUL-terminated UTF-16 string.
        let handle = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }.ok()?;
        // SAFETY: `GetLastError` immediately inspects the result of `CreateMutexW`.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            let _ = unsafe { CloseHandle(handle) };
            focus_existing_window();
            return None;
        }
        Some(Self { handle })
    }
}

impl Drop for SingleInstanceGuard {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: `self.handle` was returned by `CreateMutexW` and is closed once on drop.
            let _ = unsafe { CloseHandle(self.handle) };
        }
    }
}

#[allow(unsafe_code)]
fn focus_existing_window() {
    let title = to_wide_null(OsStr::new(crate::WINDOW_TITLE));
    // SAFETY: `title` is a valid NUL-terminated UTF-16 string.
    if let Ok(hwnd) = unsafe { FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) } {
        if !hwnd.0.is_null() {
            // SAFETY: `hwnd` is a valid top-level window handle returned by `FindWindowW`.
            let _ = unsafe { ShowWindow(hwnd, SW_RESTORE) };
            let _ = unsafe { SetForegroundWindow(hwnd) };
        }
    }
}

#[allow(unsafe_code)]
fn run_file_dialog(pick_folder: bool) -> Option<PathBuf> {
    // SAFETY: Standard STA COM initialization paired with `CoUninitialize` below when `is_ok()`.
    let com_hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let should_uninit = com_hr.is_ok();

    let result = (|| -> Option<PathBuf> {
        // SAFETY: `FileOpenDialog` is a standard Windows shell COM class.
        let dialog: IFileOpenDialog =
            unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) }.ok()?;

        // SAFETY: Valid COM method calls on `dialog`.
        unsafe {
            let mut opts = dialog.GetOptions().ok()?;
            opts |= FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST;
            if pick_folder {
                opts |= FOS_PICKFOLDERS;
            } else {
                opts |= FOS_FILEMUSTEXIST;
            }
            dialog.SetOptions(opts).ok()?;

            let title = to_wide_null(OsStr::new(if pick_folder {
                "Choose an unpacked FableExt mod folder"
            } else {
                "Choose a FableExt mod archive (.zip)"
            }));
            let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));

            if !pick_folder {
                let n1 = to_wide_null(OsStr::new("Mods (*.zip)"));
                let s1 = to_wide_null(OsStr::new("*.zip"));
                let n2 = to_wide_null(OsStr::new("All files (*.*)"));
                let s2 = to_wide_null(OsStr::new("*.*"));
                let filters = [
                    COMDLG_FILTERSPEC {
                        pszName: PCWSTR(n1.as_ptr()),
                        pszSpec: PCWSTR(s1.as_ptr()),
                    },
                    COMDLG_FILTERSPEC {
                        pszName: PCWSTR(n2.as_ptr()),
                        pszSpec: PCWSTR(s2.as_ptr()),
                    },
                ];
                let _ = dialog.SetFileTypes(&filters);
            }

            dialog.Show(None).ok()?;
            let item: IShellItem = dialog.GetResult().ok()?;
            let raw: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let path = raw.to_string().ok().map(PathBuf::from);
            CoTaskMemFree(Some(raw.0.cast()));
            path
        }
    })();

    if should_uninit {
        // SAFETY: Matches successful `CoInitializeEx` above on this thread.
        unsafe { CoUninitialize() };
    }
    result
}

/// Opens a local folder or file in Windows Explorer / default text viewer.
///
/// Refuses non-existent paths so it can never be misused to launch URLs or network schemes.
#[allow(unsafe_code)]
fn open_local_path(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("Path does not exist yet: {}", path.display()));
    }
    let verb = to_wide_null(OsStr::new("open"));
    let target = to_wide_null(path.as_os_str());
    // SAFETY: Both `verb` and `target` are NUL-terminated UTF-16 strings alive across the call.
    let res = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (res.0 as usize) <= 32 {
        return Err(format!("Windows could not open '{}'.", path.display()));
    }
    Ok(())
}

/// Loads Windows' system UI fonts (`Segoe UI` and `Consolas`, with standard fallbacks) into an
/// [`egui::FontDefinitions`] table so `FableExt Mods.exe` needs zero bundled third-party fonts.
#[must_use]
pub fn load_windows_fonts() -> FontDefinitions {
    let mut defs = FontDefinitions::empty();

    let win_dir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let fonts_dir = win_dir.join("Fonts");

    let prop_candidates = [
        ("segoe_ui", "segoeui.ttf"),
        ("arial", "arial.ttf"),
        ("tahoma", "tahoma.ttf"),
    ];
    let mut prop_names = Vec::new();
    for (name, file) in prop_candidates {
        if let Ok(bytes) = fs::read(fonts_dir.join(file)) {
            defs.font_data
                .insert(name.to_owned(), Arc::new(FontData::from_owned(bytes)));
            prop_names.push(name.to_owned());
            break;
        }
    }
    // Optional CJK / symbol fallback when present on Windows so non-ASCII mod names never render tofu.
    for (name, file) in [
        ("segoe_sym", "seguisym.ttf"),
        ("meiryo", "msgothic.ttc"),
        ("yahei", "msyh.ttc"),
    ] {
        if let Ok(bytes) = fs::read(fonts_dir.join(file)) {
            defs.font_data
                .insert(name.to_owned(), Arc::new(FontData::from_owned(bytes)));
            prop_names.push(name.to_owned());
        }
    }

    let mut mono_names = Vec::new();
    if let Ok(bytes) = fs::read(fonts_dir.join("consola.ttf")) {
        defs.font_data
            .insert("consolas".to_owned(), Arc::new(FontData::from_owned(bytes)));
        mono_names.push("consolas".to_owned());
    }
    mono_names.extend(prop_names.iter().cloned());

    defs.families.insert(FontFamily::Proportional, prop_names);
    defs.families.insert(FontFamily::Monospace, mono_names);
    defs
}

/// Installs Windows' system UI fonts onto `ctx`.
pub fn install_windows_fonts(ctx: &egui::Context) {
    ctx.set_fonts(load_windows_fonts());
}
