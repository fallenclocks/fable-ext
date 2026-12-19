//! Player on/off switch state (`_config/fablex_mods.json`) and running-game lock
//! (`_runtime/running.lock`) (`#286`).

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::error::InstallError;

/// File name inside `FableExtMods/_config/` storing the player's switched-off mods.
pub const MODS_STATE_FILE: &str = "fablex_mods.json";

/// Current schema version of `fablex_mods.json`.
pub const MODS_STATE_SCHEMA_VERSION: u32 = 1;

/// Relative path under `FableExtMods/` of the OS-locked file held while the game runs.
pub const RUNNING_LOCK_REL_DIR: &str = "_runtime";
/// File name of the OS-locked file held while the game runs.
pub const RUNNING_LOCK_FILE: &str = "running.lock";

/// Deserialized `FableExtMods/_config/fablex_mods.json`.
///
/// Unknown JSON keys and unknown mod IDs are intentionally ignored so older and newer
/// FableExt versions interoperate without error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModsState {
    /// Format version (`1`).
    pub schema_version: u32,
    /// Sorted set of `mod_id`s switched off by the player.
    pub off: BTreeSet<String>,
}

impl Default for ModsState {
    fn default() -> Self {
        Self {
            schema_version: MODS_STATE_SCHEMA_VERSION,
            off: BTreeSet::new(),
        }
    }
}

/// Path to `FableExtMods/_config/fablex_mods.json`.
#[must_use]
pub fn mods_state_path(mods_dir: &Path) -> PathBuf {
    mods_dir.join("_config").join(MODS_STATE_FILE)
}

/// Loads `FableExtMods/_config/fablex_mods.json`.
///
/// - Missing file -> empty [`ModsState`], `None` warning.
/// - Unknown keys or unknown mod IDs -> ignored cleanly, `None` warning.
/// - Unreadable, corrupt, or truncated file -> empty [`ModsState`] plus `Some(warning)`.
#[must_use]
pub fn load_mods_state(mods_dir: &Path) -> (ModsState, Option<String>) {
    let path = mods_state_path(mods_dir);
    let raw = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return (ModsState::default(), None),
        Err(e) => {
            return (
                ModsState::default(),
                Some(format!(
                    "Could not read '{}': {e}; treating all mods as switched on.",
                    path.display()
                )),
            );
        }
    };
    match serde_json::from_str::<ModsState>(&raw) {
        Ok(mut state) => {
            if state.schema_version == 0 {
                state.schema_version = MODS_STATE_SCHEMA_VERSION;
            }
            (state, None)
        }
        Err(e) => (
            ModsState::default(),
            Some(format!(
                "Could not parse '{}': {e}; treating all mods as switched on.",
                path.display()
            )),
        ),
    }
}

/// Atomically saves `state` to `FableExtMods/_config/fablex_mods.json` (temp file + sync + rename).
pub fn save_mods_state(mods_dir: &Path, state: &ModsState) -> Result<(), InstallError> {
    let path = mods_state_path(mods_dir);
    let parent = path.parent().expect("_config parent");
    fs::create_dir_all(parent).map_err(|e| InstallError::io(parent, e))?;

    let mut normalized = state.clone();
    normalized.schema_version = MODS_STATE_SCHEMA_VERSION;
    let mut bytes = serde_json::to_vec_pretty(&normalized)?;
    bytes.push(b'\n');

    atomic_write(&path, &bytes)
}

/// Writes `bytes` to `target` via a sibling temp file, `sync_all()`, handle close, and rename.
pub(crate) fn atomic_write(target: &Path, bytes: &[u8]) -> Result<(), InstallError> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| InstallError::io(parent, e))?;
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("fablex");
    let pid = std::process::id();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{name}.{pid}.{seq}.tmp"));

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)
        .map_err(|e| InstallError::io(&tmp_path, e))?;
    let write_res = (|| -> io::Result<()> {
        file.write_all(bytes)?;
        file.flush()?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(InstallError::io(&tmp_path, err));
    }
    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(InstallError::io(target, err));
    }
    Ok(())
}

/// Path to `FableExtMods/_runtime/running.lock`.
#[must_use]
pub fn running_lock_path(mods_dir: &Path) -> PathBuf {
    mods_dir.join(RUNNING_LOCK_REL_DIR).join(RUNNING_LOCK_FILE)
}

/// Guard holding an exclusive OS file lock on `FableExtMods/_runtime/running.lock`.
///
/// The OS releases this lock automatically when the guard is dropped, on clean exit, or if the
/// game process crashes or is terminated.
#[derive(Debug)]
pub struct RunningLockGuard {
    _file: File,
    path: PathBuf,
}

impl RunningLockGuard {
    /// Path to the locked file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Acquires the exclusive `FableExtMods/_runtime/running.lock` for the active game session.
pub fn acquire_running_lock(mods_dir: &Path) -> io::Result<RunningLockGuard> {
    let path = running_lock_path(mods_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&path)?;
    match file.try_lock() {
        Ok(()) => {
            let _ = writeln!(file, "pid={}", std::process::id());
            let _ = file.flush();
            Ok(RunningLockGuard { _file: file, path })
        }
        Err(TryLockError::WouldBlock) => Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "running.lock is already held by a running game process",
        )),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// Returns `true` if `FableExtMods/_runtime/running.lock` is currently locked by a live game.
#[must_use]
pub fn is_game_running(mods_dir: &Path) -> bool {
    let path = running_lock_path(mods_dir);
    if !path.exists() {
        return false;
    }
    let file = match OpenOptions::new().read(true).write(true).open(&path) {
        Ok(f) => f,
        Err(e) => {
            // Windows ERROR_SHARING_VIOLATION (32) or PermissionDenied on an actively locked file.
            return matches!(e.raw_os_error(), Some(32 | 33))
                || e.kind() == io::ErrorKind::WouldBlock;
        }
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            false
        }
        Err(TryLockError::WouldBlock) => true,
        Err(TryLockError::Error(e)) => matches!(e.raw_os_error(), Some(32 | 33)),
    }
}
