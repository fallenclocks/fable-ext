//! Atomic one-shot safe-mode request (`_config/safe_mode_once`) used by
//! `Start-FableExt-SafeMode.cmd` without invoking PowerShell (AUD-02).

use std::fs::{self, Metadata, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::cli::DoctorArgs;

/// Environment variable set by `Start-FableExt-SafeMode.cmd` to pass `%~dp0` safely
/// without `cmd.exe` argument-quoting pitfalls on hostile directory names.
pub const SAFE_MODE_MODS_DIR_ENV: &str = "FX_SAFE_MODS_DIR";

/// File name of the one-shot safe-mode marker under `<mods_dir>/_config/`.
pub const SAFE_MODE_ONCE_FILE: &str = "safe_mode_once";

/// Returns `true` when `meta` is a symlink or (on Windows) a reparse point / junction.
fn is_symlink_or_reparse(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        meta.file_type().is_symlink()
            || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

/// Resolves the `FableExtMods` directory for `--request-safe-mode`.
pub fn resolve_safe_mode_mods_dir(args: &DoctorArgs) -> Result<PathBuf, String> {
    if let Some(ref mods_dir) = args.mods_dir {
        return Ok(mods_dir.clone());
    }
    if let Some(env_dir) = std::env::var_os(SAFE_MODE_MODS_DIR_ENV) {
        if !env_dir.is_empty() {
            return Ok(PathBuf::from(env_dir));
        }
    }
    if let Some(ref game_dir) = args.game_dir {
        return Ok(game_dir.join("FableExtMods"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(bin_dir) = exe.parent() {
            if bin_dir
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("_bin"))
            {
                if let Some(mods_dir) = bin_dir.parent() {
                    return Ok(mods_dir.to_path_buf());
                }
            }
        }
    }
    Err("could not determine FableExtMods directory for safe mode request".to_owned())
}

/// Atomically creates an empty `<mods_dir>/_config/safe_mode_once` marker file.
///
/// - Refuses to traverse a symlink or Windows reparse point at `_config`.
/// - Refuses to overwrite an existing `_config` regular file or an existing
///   `safe_mode_once` request (uses `create_new(true)` / `CREATE_NEW`).
pub fn request_safe_mode_once(mods_dir: &Path) -> Result<PathBuf, String> {
    let mods_meta = fs::symlink_metadata(mods_dir).map_err(|e| {
        format!(
            "mods directory '{}' is not accessible: {e}",
            mods_dir.display()
        )
    })?;
    if !mods_meta.file_type().is_dir() {
        return Err(format!(
            "mods path '{}' is not a directory",
            mods_dir.display()
        ));
    }

    let cfg_dir = mods_dir.join("_config");
    match fs::symlink_metadata(&cfg_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err(format!(
                    "refusing to write safe mode marker through reparse point or symlink '{}'",
                    cfg_dir.display()
                ));
            }
            if !meta.file_type().is_dir() {
                return Err(format!(
                    "'{}' exists and is not a directory",
                    cfg_dir.display()
                ));
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            fs::create_dir(&cfg_dir)
                .map_err(|err| format!("failed creating '{}': {err}", cfg_dir.display()))?;
            let meta = fs::symlink_metadata(&cfg_dir)
                .map_err(|err| format!("failed inspecting '{}': {err}", cfg_dir.display()))?;
            if is_symlink_or_reparse(&meta) || !meta.file_type().is_dir() {
                return Err(format!(
                    "refusing to write safe mode marker into '{}'",
                    cfg_dir.display()
                ));
            }
        }
        Err(e) => {
            return Err(format!("failed inspecting '{}': {e}", cfg_dir.display()));
        }
    }

    let marker = cfg_dir.join(SAFE_MODE_ONCE_FILE);
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&marker)
        .map_err(|e| {
            format!(
                "could not create new safe mode marker '{}' (an existing request is kept intact): {e}",
                marker.display()
            )
        })?;
    Ok(marker)
}
