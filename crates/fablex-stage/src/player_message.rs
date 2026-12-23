//! Windows messages for what a player has to know and the overlay did not show (`#393`).
//!
//! A warning about mod save data goes to `_runtime/unshown_save_warnings.json` first and is
//! removed once the overlay has drawn it. What is still there at the next start was never seen,
//! whatever the reason: the overlay was turned off, could not draw, or the game closed first.
//! Only the game's own start ([`crate::fablex_bootstrap`]) opens a message, never a test or tool.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};

const UNSHOWN_FILE: &str = "unshown_save_warnings.json";

/// A broken disk can fail on every save. The first warnings say what went wrong.
const MAX_WARNINGS: usize = 5;

const HELP: &str = "Help: https://fablex.dev/getting-started/troubleshooting/";

/// A save warning that the player has not seen yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SaveWarning {
    pub code: String,
    pub message: String,
}

static WAITING: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn unshown_path(mods_dir: &Path) -> PathBuf {
    mods_dir.join("_runtime").join(UNSHOWN_FILE)
}

fn read_unshown(mods_dir: &Path) -> Vec<SaveWarning> {
    fs::read(unshown_path(mods_dir))
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default()
}

/// Keeps a save warning on disk until [`forget_save_warnings`].
pub(crate) fn remember_save_warning(mods_dir: &Path, code: &str, message: &str) {
    let mut warnings = read_unshown(mods_dir);
    if warnings.len() >= MAX_WARNINGS || warnings.iter().any(|w| w.message == message) {
        return;
    }
    warnings.push(SaveWarning {
        code: code.to_owned(),
        message: message.to_owned(),
    });
    if let Err(err) = crate::boot_state::write_json_atomic(&unshown_path(mods_dir), &warnings) {
        tracing::warn!("could not keep a save warning for the next start: {err}");
    }
}

/// The overlay has drawn the warnings.
pub(crate) fn forget_save_warnings(mods_dir: &Path) {
    let _ = fs::remove_file(unshown_path(mods_dir));
}

/// Takes the save warnings that an earlier session could not show.
pub(crate) fn take_unshown_save_warnings(mods_dir: &Path) -> Vec<SaveWarning> {
    let warnings = read_unshown(mods_dir);
    forget_save_warnings(mods_dir);
    warnings
}

pub(crate) fn save_warnings_text(warnings: &[SaveWarning]) -> String {
    let list: Vec<String> = warnings
        .iter()
        .map(|w| format!("- {} ({})", w.message, w.code))
        .collect();
    format!(
        "The last time you played, FableExt had a problem with the save data of your mods and could not show it in the game:\n\n{}",
        list.join("\n")
    )
}

pub(crate) fn started_without_mods_text(unfinished_starts: u32) -> String {
    format!(
        "FableExt started without your mods and without its in-game overlay, because the last {unfinished_starts} starts of the game did not finish.\n\nUse a separate save slot until your mods are back. The next start loads them again.\n\nIf the game only starts without the overlay, set overlay_enabled = false under [ui] in FableExtMods\\_config\\fablex.toml."
    )
}

/// For a start that failed because FableExt's own folder is read-only. There is no log then.
pub(crate) fn cannot_write_text(mods_dir: &Path) -> String {
    format!(
        "FableExt did not start, because Windows does not let the game create files in this folder:\n\n{}\n\nThe game runs without mods. Check that the folder is not read-only, and that \"Controlled folder access\" in Windows Security allows the game.",
        mods_dir.display()
    )
}

/// `true` when a file can be created in `_runtime`.
pub(crate) fn can_write(mods_dir: &Path) -> bool {
    let probe = mods_dir.join("_runtime").join(".write-test");
    let ok =
        fs::create_dir_all(mods_dir.join("_runtime")).is_ok() && fs::write(&probe, b"").is_ok();
    let _ = fs::remove_file(&probe);
    ok
}

/// Queues `text` for [`show_waiting`].
pub(crate) fn queue(text: String) {
    WAITING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(text);
}

pub(crate) fn take_waiting() -> Vec<String> {
    std::mem::take(&mut *WAITING.lock().unwrap_or_else(PoisonError::into_inner))
}

/// Shows the queued messages in one Windows message box. The game does not wait for it.
pub(crate) fn show_waiting() {
    let texts = take_waiting();
    if texts.is_empty() {
        return;
    }
    let text = format!("{}\n\n{HELP}", texts.join("\n\n"));
    let shown = std::thread::Builder::new()
        .name("fablex-player-message".to_owned())
        .spawn(move || open_box(&text));
    if let Err(err) = shown {
        tracing::warn!("could not show a message to the player: {err}");
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn open_box(text: &str) {
    use windows::core::{w, HSTRING};
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MB_TOPMOST,
    };

    let text = HSTRING::from(text);
    // SAFETY: both strings are NUL-terminated and outlive the call; no owner window is needed.
    let result = unsafe {
        MessageBoxW(
            None,
            &text,
            w!("FableExt"),
            MB_OK | MB_ICONWARNING | MB_SETFOREGROUND | MB_TOPMOST,
        )
    };
    if result.0 == 0 {
        tracing::warn!("could not show a message to the player");
    }
}

#[cfg(not(windows))]
fn open_box(text: &str) {
    tracing::warn!("{text}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_save_warning_is_kept_once_until_it_is_taken() {
        let tmp = tempfile::tempdir().unwrap();
        let mods = tmp.path();
        assert_eq!(take_unshown_save_warnings(mods), []);

        remember_save_warning(mods, "FX-E403", "disk full");
        remember_save_warning(mods, "FX-E403", "disk full");
        remember_save_warning(mods, "FX-W036", "old data");
        let warnings = take_unshown_save_warnings(mods);
        assert_eq!(warnings.len(), 2);
        let text = save_warnings_text(&warnings);
        assert!(text.contains("- disk full (FX-E403)\n- old data (FX-W036)"));
        assert_eq!(take_unshown_save_warnings(mods), []);
    }

    #[test]
    fn many_save_warnings_stay_readable() {
        let tmp = tempfile::tempdir().unwrap();
        for i in 0..50 {
            remember_save_warning(tmp.path(), "FX-E403", &format!("failure {i}"));
        }
        assert_eq!(take_unshown_save_warnings(tmp.path()).len(), MAX_WARNINGS);
    }

    #[test]
    fn a_damaged_file_is_no_warning() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("_runtime")).unwrap();
        fs::write(unshown_path(tmp.path()), "{").unwrap();
        assert_eq!(take_unshown_save_warnings(tmp.path()), []);
    }
}
