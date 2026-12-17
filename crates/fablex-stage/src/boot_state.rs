//! Persistent boot state for `#276` (`last_boot.json`) and `#277` (boot-loop guard).
//!
//! * `FableExtMods/_runtime/logs/last_boot.json` records the last completed Stage 1 boot so
//!   `fablex doctor` and crash bundles can tell whether the core DLL actually reached Stage 1
//!   and compare its timestamp against `proxy_boot.txt`.
//! * `FableExtMods/_runtime/boot_state.json` counts consecutive starts that never completed
//!   their first running frame with mods loaded. After [`BOOT_LOOP_THRESHOLD`] (2) unfinished
//!   starts, the next launch automatically skips native plugins (`BootSafeMode::NoNative`) so
//!   the player can get back into the game; one clean frame resets the counter to zero.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::boot::BootSafeMode;

/// File name of the last successful Stage 1 summary inside `_runtime/logs/`.
pub const LAST_BOOT_FILE: &str = "last_boot.json";

/// Schema identifier for [`LastBootRecord`].
pub const LAST_BOOT_SCHEMA: &str = "fablex.last-boot/1";

/// File name of the boot-loop marker inside `_runtime/`.
pub const BOOT_STATE_FILE: &str = "boot_state.json";

/// Schema identifier for [`BootLoopState`].
pub const BOOT_STATE_SCHEMA: &str = "fablex.boot-state/1";

/// Consecutive unfinished starts before the boot-loop guard automatically skips native plugins.
pub const BOOT_LOOP_THRESHOLD: u32 = 2;

/// Summary of the most recent completed Stage 1 boot (`_runtime/logs/last_boot.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastBootRecord {
    /// Schema version (`fablex.last-boot/1`).
    pub schema: String,
    /// Unix timestamp in seconds when Stage 1 completed.
    pub ts_unix: u64,
    /// FableExt package version (`CARGO_PKG_VERSION`).
    pub fablex_version: String,
    /// Short git commit hash embedded at build time, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fablex_commit: Option<String>,
    /// Active core runtime (`"fablex"` or `"sledgehammer"`).
    pub runtime: String,
    /// Host executable file name (for example `Fable.exe`).
    pub exe: String,
    /// Game file version if reported by the EXE.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_version: Option<String>,
    /// Lowercase hex SHA-256 of the host EXE, if probed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exe_sha256: Option<String>,
    /// What triggered Stage 1 (`"present"`, `"fallback-timer"`, `"explicit"`, ...).
    pub stage1_trigger: String,
    /// Effective boot safe mode for this start (`"off"`, `"no_mods"`, `"no_native"`).
    #[serde(default = "default_safe_mode_str")]
    pub safe_mode: String,
    /// `true` when the boot-loop guard automatically skipped native plugins on this start.
    #[serde(default)]
    pub boot_loop_guarded: bool,
    /// Number of prior consecutive unfinished starts observed when this boot began.
    #[serde(default)]
    pub boot_loop_unfinished_starts: u32,
    /// Enabled mod IDs loaded during Stage 1, in load order.
    #[serde(default)]
    pub loaded_mods: Vec<String>,
    /// Disabled mod IDs and their `FX-*` diagnostic codes.
    #[serde(default)]
    pub disabled_mods: BTreeMap<String, Vec<String>>,
}

fn default_safe_mode_str() -> String {
    "off".to_owned()
}

/// On-disk boot-loop state (`_runtime/boot_state.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootLoopState {
    /// Schema identifier (`fablex.boot-state/1`).
    pub schema: String,
    /// Consecutive starts that entered Stage 0 without reaching their first healthy frame.
    pub unfinished_starts: u32,
    /// Whether the most recent start ran under the automatic boot-loop guard.
    #[serde(default)]
    pub guard_active: bool,
    /// Unix timestamp in seconds of the most recent Stage 0 attempt.
    #[serde(default)]
    pub last_start_unix: u64,
}

/// Decision produced at Stage 0 by [`begin_boot_attempt`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootLoopDecision {
    /// Effective safe mode for this launch (manual switch or automatic boot-loop guard).
    pub effective_safe_mode: BootSafeMode,
    /// `true` when the automatic boot-loop guard downgraded this launch to `NoNative`.
    pub boot_loop_guarded: bool,
    /// Number of prior consecutive unfinished starts observed before this launch.
    pub prior_unfinished_starts: u32,
}

/// Path to `<mods_dir>/_runtime/logs/last_boot.json`.
#[must_use]
pub fn last_boot_path(mods_dir: &Path) -> PathBuf {
    mods_dir.join("_runtime").join("logs").join(LAST_BOOT_FILE)
}

/// Path to `<mods_dir>/_runtime/boot_state.json`.
#[must_use]
pub fn boot_state_path(mods_dir: &Path) -> PathBuf {
    mods_dir.join("_runtime").join(BOOT_STATE_FILE)
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, format!("{json}\n"))?;
    if fs::rename(&tmp, path).is_err() {
        // Fallback if target cannot be atomically replaced.
        fs::write(path, format!("{json}\n"))?;
        let _ = fs::remove_file(&tmp);
    }
    Ok(())
}

/// Records the start of a Stage 0 boot attempt and checks whether the automatic boot-loop
/// guard should activate (`#277`).
///
/// When `manual_safe_mode` is [`BootSafeMode::Off`], the unfinished-start counter is read and
/// incremented before mods load; once `unfinished_starts >= BOOT_LOOP_THRESHOLD` (2), this
/// launch automatically switches to [`BootSafeMode::NoNative`].
#[must_use]
pub fn begin_boot_attempt(mods_dir: &Path, manual_safe_mode: BootSafeMode) -> BootLoopDecision {
    let path = boot_state_path(mods_dir);
    let existing = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<BootLoopState>(&raw).ok())
        .filter(|s| s.schema == BOOT_STATE_SCHEMA)
        .unwrap_or(BootLoopState {
            schema: BOOT_STATE_SCHEMA.to_owned(),
            unfinished_starts: 0,
            guard_active: false,
            last_start_unix: 0,
        });

    if manual_safe_mode != BootSafeMode::Off {
        return BootLoopDecision {
            effective_safe_mode: manual_safe_mode,
            boot_loop_guarded: false,
            prior_unfinished_starts: existing.unfinished_starts,
        };
    }

    let prior = existing.unfinished_starts;
    let guarded = prior >= BOOT_LOOP_THRESHOLD;
    let updated = BootLoopState {
        schema: BOOT_STATE_SCHEMA.to_owned(),
        unfinished_starts: prior.saturating_add(1),
        guard_active: guarded,
        last_start_unix: now_unix_secs(),
    };
    let _ = write_json_atomic(&path, &updated);

    BootLoopDecision {
        effective_safe_mode: if guarded {
            BootSafeMode::NoNative
        } else {
            BootSafeMode::Off
        },
        boot_loop_guarded: guarded,
        prior_unfinished_starts: prior,
    }
}

/// Clears the boot-loop marker after a frame has run cleanly (`#277`).
pub fn mark_boot_healthy(mods_dir: &Path) {
    let path = boot_state_path(mods_dir);
    let cleared = BootLoopState {
        schema: BOOT_STATE_SCHEMA.to_owned(),
        unfinished_starts: 0,
        guard_active: false,
        last_start_unix: now_unix_secs(),
    };
    let _ = write_json_atomic(&path, &cleared);
}

/// Reads the current [`BootLoopState`] if present and valid.
#[must_use]
pub fn read_boot_state(mods_dir: &Path) -> Option<BootLoopState> {
    let raw = fs::read_to_string(boot_state_path(mods_dir)).ok()?;
    let state: BootLoopState = serde_json::from_str(&raw).ok()?;
    (state.schema == BOOT_STATE_SCHEMA).then_some(state)
}

/// Writes `<mods_dir>/_runtime/logs/last_boot.json` atomically (`#276`).
pub fn write_last_boot(mods_dir: &Path, record: &LastBootRecord) {
    let _ = write_json_atomic(&last_boot_path(mods_dir), record);
}

/// Reads `<mods_dir>/_runtime/logs/last_boot.json` if present and valid.
#[must_use]
pub fn read_last_boot(mods_dir: &Path) -> Option<LastBootRecord> {
    let raw = fs::read_to_string(last_boot_path(mods_dir)).ok()?;
    let rec: LastBootRecord = serde_json::from_str(&raw).ok()?;
    (rec.schema == LAST_BOOT_SCHEMA).then_some(rec)
}

/// Returns the short build-time git commit hash embedded by `build.rs`, if available.
#[must_use]
pub fn build_commit_hash() -> Option<String> {
    option_env!("FABLEX_GIT_SHA")
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "unknown")
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn two_unfinished_starts_trip_guard_and_one_good_frame_clears_it() {
        let tmp = tempdir().unwrap();
        let mods_dir = tmp.path();

        // Start 1: crashes before frame 1 -> unfinished_starts becomes 1.
        let d1 = begin_boot_attempt(mods_dir, BootSafeMode::Off);
        assert_eq!(d1.effective_safe_mode, BootSafeMode::Off);
        assert!(!d1.boot_loop_guarded);
        assert_eq!(d1.prior_unfinished_starts, 0);

        // Start 2: crashes before frame 1 -> unfinished_starts becomes 2.
        let d2 = begin_boot_attempt(mods_dir, BootSafeMode::Off);
        assert_eq!(d2.effective_safe_mode, BootSafeMode::Off);
        assert!(!d2.boot_loop_guarded);
        assert_eq!(d2.prior_unfinished_starts, 1);

        // Start 3: boot-loop guard activates -> skips native plugins!
        let d3 = begin_boot_attempt(mods_dir, BootSafeMode::Off);
        assert_eq!(d3.effective_safe_mode, BootSafeMode::NoNative);
        assert!(d3.boot_loop_guarded);
        assert_eq!(d3.prior_unfinished_starts, 2);

        // Start 3 finishes frame 1 cleanly -> guard clears.
        mark_boot_healthy(mods_dir);
        let state = read_boot_state(mods_dir).unwrap();
        assert_eq!(state.unfinished_starts, 0);
        assert!(!state.guard_active);

        // Start 4: normal launch again!
        let d4 = begin_boot_attempt(mods_dir, BootSafeMode::Off);
        assert_eq!(d4.effective_safe_mode, BootSafeMode::Off);
        assert!(!d4.boot_loop_guarded);
        assert_eq!(d4.prior_unfinished_starts, 0);
    }

    #[test]
    fn last_boot_round_trips() {
        let tmp = tempdir().unwrap();
        let mut disabled = BTreeMap::new();
        disabled.insert("broken_mod".to_owned(), vec!["FX-E304".to_owned()]);
        let rec = LastBootRecord {
            schema: LAST_BOOT_SCHEMA.to_owned(),
            ts_unix: 1_765_980_123,
            fablex_version: "0.1.0".to_owned(),
            fablex_commit: Some("abc1234".to_owned()),
            runtime: "fablex".to_owned(),
            exe: "Fable.exe".to_owned(),
            game_version: Some("1.0.0.0".to_owned()),
            exe_sha256: Some("a".repeat(64)),
            stage1_trigger: "present".to_owned(),
            safe_mode: "off".to_owned(),
            boot_loop_guarded: false,
            boot_loop_unfinished_starts: 0,
            loaded_mods: vec!["good_mod".to_owned()],
            disabled_mods: disabled,
        };
        write_last_boot(tmp.path(), &rec);
        assert_eq!(read_last_boot(tmp.path()), Some(rec));
    }
}
