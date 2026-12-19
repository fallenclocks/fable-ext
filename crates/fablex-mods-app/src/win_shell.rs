//! Windows shell helpers for `FableExt Mods.exe` (`#287`):
//! - single-instance named mutex (`Local\FableExtModsApp`)
//! - native file and folder pickers (`IFileOpenDialog`)
//! - opening local folders/logs in Explorer/default viewer (`ShellExecuteW`)
//! - loading Windows system UI fonts (`Segoe UI` / `Consolas`) so no bundled fonts are needed.

use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{FontData, FontDefinitions, FontFamily};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, IShellItem, ShellExecuteW, FOS_FILEMUSTEXIST,
    FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOWNORMAL,
};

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
    let title = to_wide_null(OsStr::new("FableExt Mods"));
    // SAFETY: `title` is a valid NUL-terminated UTF-16 string.
    if let Ok(hwnd) = unsafe { FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) } {
        if !hwnd.0.is_null() {
            // SAFETY: `hwnd` is a valid top-level window handle returned by `FindWindowW`.
            let _ = unsafe { ShowWindow(hwnd, SW_RESTORE) };
            let _ = unsafe { SetForegroundWindow(hwnd) };
        }
    }
}

/// Opens a native Windows file picker for mod `.zip` archives or ID tables.
#[allow(unsafe_code)]
#[must_use]
pub fn pick_mod_archive() -> Option<PathBuf> {
    run_file_dialog(false)
}

/// Opens a native Windows folder picker for unpacked mod folders.
#[allow(unsafe_code)]
#[must_use]
pub fn pick_mod_folder() -> Option<PathBuf> {
    run_file_dialog(true)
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
                let n1 = to_wide_null(OsStr::new("Mod archives & ID tables (*.zip;*.json)"));
                let s1 = to_wide_null(OsStr::new("*.zip;*.json"));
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
pub fn open_local_path(path: &Path) -> Result<(), String> {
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
