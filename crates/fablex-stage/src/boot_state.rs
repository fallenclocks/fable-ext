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
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

/// Consecutive unfinished starts before the boot-loop guard escalates to skipping all mods (`no_mods`).
pub const BOOT_LOOP_NO_MODS_THRESHOLD: u32 = 3;

/// Healthy frames required in Stage 1 before clearing `boot_state.json`.
pub const BOOT_HEALTHY_FRAMES: u64 = 10;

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
    /// Why each mod is off, in a sentence for the player. Also lists the mods that the player
    /// switched off, which have no code and are not in `disabled_mods`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub disabled_reasons: BTreeMap<String, String>,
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

pub(crate) fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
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

#[derive(Serialize, Deserialize)]
struct RecoveryBoundary {
    cutoff_ms: u64,
    recovery_open: bool,
}

/// Keep the latest no-mods boot independently of last_boot.json. A later normal
/// boot must not mistake a recovery save for the completion of an earlier snapshot.
/// Aging the marker out is unsafe: pairing compares two file times.
pub(crate) fn recovery_boundary(
    mods_dir: &Path,
    mode: BootSafeMode,
) -> std::io::Result<Option<u64>> {
    recovery_boundary_with_timeout(mods_dir, mode, Duration::from_millis(250))
}

fn recovery_boundary_with_timeout(
    mods_dir: &Path,
    mode: BootSafeMode,
    lock_timeout: Duration,
) -> std::io::Result<Option<u64>> {
    use std::io::{Error, ErrorKind};

    let dir = mods_dir.join("_runtime");
    fs::create_dir_all(&dir)?;
    let path = dir.join("recovery_boundary.json");
    // Lock a stable file, never the destination replaced by rename. All readers
    // take the same lock. A nonempty lock file survives an interrupted update,
    // even if the first marker could not be created. Closing releases the OS lock.
    let unsafe_flag = dir.join("recovery_boundary.unsafe");
    let lock = acquire_boundary_lock(&dir, mode, lock_timeout).inspect_err(|_| {
        // The primary sentinel is unavailable. Never clear this independent
        // fallback automatically, even if another writer finishes successfully.
        if mode == BootSafeMode::NoMods {
            if let Ok(flag) = fs::File::create_new(&unsafe_flag) {
                let _ = flag.sync_all();
                #[cfg(unix)]
                let _ = fs::File::open(&dir).and_then(|dir| dir.sync_all());
            }
        }
    })?;
    if unsafe_flag.try_exists()? {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "recovery_boundary.unsafe is present",
        ));
    }
    let previous = match fs::File::open(&path) {
        Ok(file) => {
            let marker = serde_json::from_reader::<_, RecoveryBoundary>(file)?;
            if marker.cutoff_ms == 0 {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    "zero recovery timestamp",
                ));
            }
            marker
        }
        Err(err) if err.kind() == ErrorKind::NotFound => RecoveryBoundary {
            cutoff_ms: 0,
            recovery_open: false,
        },
        Err(err) => return Err(err),
    };
    let recovery_open = mode == BootSafeMode::NoMods;
    if !recovery_open && !previous.recovery_open {
        return Ok((previous.cutoff_ms > 0).then_some(previous.cutoff_ms));
    }

    // Close the interval exactly once. This excludes snapshots dated during
    // recovery without suppressing later ordinary interrupted saves.
    if !recovery_open {
        lock.set_len(1)?;
        lock.sync_all()?;
    }
    let cutoff = previous.cutoff_ms.max(fablex_sdk::unix_now_ms());
    let marker = RecoveryBoundary {
        cutoff_ms: cutoff,
        recovery_open,
    };
    let next = dir.join("recovery_boundary.next");
    {
        let mut file = fs::File::create_new(&next)?;
        serde_json::to_writer(&mut file, &marker)?;
        file.sync_all()?;
    }
    fs::rename(next, path)?;
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    lock.set_len(0)?;
    lock.sync_all()?;
    Ok(Some(cutoff))
}

fn acquire_boundary_lock(
    dir: &Path,
    mode: BootSafeMode,
    lock_timeout: Duration,
) -> std::io::Result<fs::File> {
    use std::io::{Error, ErrorKind};
    use std::time::Instant;

    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("recovery_boundary.lock"))?;
    let start = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) if start.elapsed() < lock_timeout => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(err) => return Err(err.into()),
        }
    }
    if lock.metadata()?.len() != 0 {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "unfinished recovery marker update",
        ));
    }
    if mode == BootSafeMode::NoMods {
        lock.set_len(1)?;
        lock.sync_all()?;
    }
    Ok(lock)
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
    let effective_safe_mode = if prior >= BOOT_LOOP_NO_MODS_THRESHOLD {
        BootSafeMode::NoMods
    } else if prior >= BOOT_LOOP_THRESHOLD {
        BootSafeMode::NoNative
    } else {
        BootSafeMode::Off
    };
    let guarded = effective_safe_mode != BootSafeMode::Off;
    let updated = BootLoopState {
        schema: BOOT_STATE_SCHEMA.to_owned(),
        unfinished_starts: prior.saturating_add(1),
        guard_active: guarded,
        last_start_unix: now_unix_secs(),
    };
    let _ = write_json_atomic(&path, &updated);

    BootLoopDecision {
        effective_safe_mode,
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

/// Release channel of this build: `stable`, `candidate` or `development`.
#[must_use]
pub fn release_channel() -> &'static str {
    channel_of(option_env!("FABLEX_RELEASE_TAG").unwrap_or_default())
}

/// Channel of a release tag. Only tagged builds carry one (see `build.rs`).
fn channel_of(tag: &str) -> &'static str {
    if tag.is_empty() {
        "development"
    } else if tag.contains('-') {
        "candidate"
    } else {
        "stable"
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn channel_follows_the_release_tag() {
        assert_eq!(super::channel_of(""), "development");
        assert_eq!(super::channel_of("v0.1.0-rc.1"), "candidate");
        assert_eq!(super::channel_of("v0.1.0"), "stable");
    }

    use super::*;
    use tempfile::tempdir;

    #[test]
    fn recovery_boundary_survives_normal_boots_and_clock_rollback() {
        let tmp = tempdir().unwrap();
        let mods = tmp.path();
        let marker = mods.join("_runtime/recovery_boundary.json");
        let read = |mode| recovery_boundary(mods, mode).unwrap();
        assert_eq!(read(BootSafeMode::Off), None);
        assert_eq!(read(BootSafeMode::NoNative), None);
        assert!(!marker.exists());
        fs::create_dir(marker.with_extension("json.tmp")).unwrap();
        let first = read(BootSafeMode::NoMods).unwrap();
        assert!(first > 0);
        let closed = read(BootSafeMode::Off).unwrap();
        assert!(closed >= first);
        assert_eq!(read(BootSafeMode::Off), Some(closed));
        let future = u64::MAX - 1;
        fs::write(
            &marker,
            serde_json::to_vec(&RecoveryBoundary {
                cutoff_ms: future,
                recovery_open: true,
            })
            .unwrap(),
        )
        .unwrap();
        assert_eq!(read(BootSafeMode::NoMods), Some(future));
        assert_eq!(read(BootSafeMode::NoNative), Some(future));
        for broken in ["", "0", "broken"] {
            fs::write(&marker, broken).unwrap();
            assert!(recovery_boundary(mods, BootSafeMode::Off).is_err());
        }
    }

    #[test]
    fn recovery_boundary_serializes_writers_and_readers() {
        let tmp = tempdir().unwrap();
        let mods = tmp.path();
        let first = recovery_boundary(mods, BootSafeMode::NoMods).unwrap();
        // Exercise serialization independently of the Stage 0 latency budget.
        // On busy CI disks, queued sync_all calls can take longer than a boot waits.
        const WORKERS: usize = 8;
        let start = &std::sync::Barrier::new(WORKERS);
        let newest = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..WORKERS)
                .map(|i| {
                    scope.spawn(move || {
                        let mode = if i % 2 == 0 {
                            BootSafeMode::Off
                        } else {
                            BootSafeMode::NoMods
                        };
                        start.wait();
                        let cutoff =
                            recovery_boundary_with_timeout(mods, mode, Duration::from_secs(30))
                                .unwrap();
                        assert!(cutoff >= first);
                        cutoff
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|w| w.join().unwrap())
                .max()
                .unwrap()
        });
        let marker: RecoveryBoundary = serde_json::from_reader(
            fs::File::open(mods.join("_runtime/recovery_boundary.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(Some(marker.cutoff_ms), newest);
        // If the last writer opened recovery, the first normal boot closes it.
        let closed = recovery_boundary(mods, BootSafeMode::Off).unwrap();
        if marker.recovery_open {
            assert!(closed >= newest);
        } else {
            assert_eq!(closed, newest);
        }
        assert_eq!(recovery_boundary(mods, BootSafeMode::Off).unwrap(), closed);
    }

    #[test]
    fn held_recovery_lock_is_bounded_and_only_recovery_marks_the_restart_unsafe() {
        let tmp = tempdir().unwrap();
        let mods = tmp.path();
        let dir = mods.join("_runtime");
        fs::create_dir_all(&dir).unwrap();
        let lock = fs::File::create(dir.join("recovery_boundary.lock")).unwrap();
        lock.try_lock().unwrap();
        let flag = dir.join("recovery_boundary.unsafe");
        std::thread::scope(|scope| {
            let (done, watchdog) = std::sync::mpsc::channel();
            scope.spawn(move || {
                // Release even if a regression blocks the boot on a blocking lock.
                let result = watchdog.recv_timeout(std::time::Duration::from_secs(5));
                drop(lock);
                result.unwrap();
            });
            assert!(recovery_boundary(mods, BootSafeMode::Off).is_err());
            assert!(!flag.exists());
            assert!(recovery_boundary(mods, BootSafeMode::NoMods).is_err());
            assert!(flag.is_file());
            done.send(()).unwrap();
        });
        assert!(recovery_boundary(mods, BootSafeMode::Off).is_err());
    }

    #[test]
    fn interrupted_recovery_update_remains_unsafe_across_restart() {
        let tmp = tempdir().unwrap();
        let mods = tmp.path();
        let blocked = mods.join("_runtime/recovery_boundary.next");
        fs::create_dir_all(&blocked).unwrap();
        assert!(recovery_boundary(mods, BootSafeMode::NoMods).is_err());
        fs::remove_dir(blocked).unwrap();
        assert!(recovery_boundary(mods, BootSafeMode::Off).is_err());
        assert!(recovery_boundary(mods, BootSafeMode::NoMods).is_err());
    }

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

        // Start 4 (if Start 3 also failed under NoNative): escalates to NoMods!
        let d_escalated = begin_boot_attempt(mods_dir, BootSafeMode::Off);
        assert_eq!(d_escalated.effective_safe_mode, BootSafeMode::NoMods);
        assert!(d_escalated.boot_loop_guarded);
        assert_eq!(d_escalated.prior_unfinished_starts, 3);

        // Clean healthy run clears the guard.
        mark_boot_healthy(mods_dir);
        let state = read_boot_state(mods_dir).unwrap();
        assert_eq!(state.unfinished_starts, 0);
        assert!(!state.guard_active);

        // Start 5: normal launch again!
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
            disabled_reasons: BTreeMap::from([("broken_mod".to_owned(), "a reason".to_owned())]),
        };
        write_last_boot(tmp.path(), &rec);
        assert_eq!(read_last_boot(tmp.path()), Some(rec));
    }
}
