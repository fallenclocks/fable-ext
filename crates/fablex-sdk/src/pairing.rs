//! Which co-save belongs to the save the game is loading, and how pending co-saves are bound.
//!
//! A co-save is bound to the bytes of the game's save, not to its file name. The v3 header of
//! every co-save carries the SHA-256 of the save it was written for. A co-save that is written
//! before the game finishes its own file waits as `<slot>.fablex.pending` and has no hash yet.
//! [`decide`] and [`finalize`] are pure functions so every row of the pairing table can be
//! verified without a game.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::cosave::{
    cosave_path_for_save, crc32_ieee, CoSaveError, CoSaveHeader, CoSaveStore, COSAVE_FLAG_PENDING,
    COSAVE_FORMAT_VERSION, COSAVE_V3_HEADER_LEN, MAX_COSAVE_FILE_BYTES,
};
use crate::fs_util::{atomic_write_file_checked, read_file_bounded, ReadBoundedError};

/// SHA-256 of a save as the game wrote it.
pub type SaveHash = [u8; 32];

/// Default clock slack (2 seconds) tolerating minor timestamp skew between co-save and save.
pub const DEFAULT_CLOCK_SLACK_MS: u64 = 2_000;

/// Default upper time bound (5 minutes) within which a `.fablex.pending` file may be adopted
/// onto a newer save. Prevents an aborted pending file from hours or days ago from being
/// adopted onto an unrelated vanilla save.
pub const DEFAULT_MAX_SAVE_DELAY_MS: u64 = 300_000;

/// The pairing fields of one co-save header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoSaveMeta {
    /// Random ID of the playthrough, made at its first save.
    pub lineage: u128,
    /// Rises by one with every save of the playthrough on this machine.
    pub checkpoint: u64,
    /// Hash of the save this co-save was written for. `None` only in a pending or unbound file.
    pub save_hash: Option<SaveHash>,
    /// Hash of the slot's save just before this checkpoint was written. `None` for a slot
    /// that held no save yet.
    pub replaces: Option<SaveHash>,
    /// When the co-save was written, in milliseconds since the Unix epoch.
    pub written_unix_ms: u64,
}

/// Everything [`decide`] reads.
#[derive(Debug, Clone, Copy)]
pub struct PairingInputs<'a> {
    /// Hash of the save being loaded.
    pub save_hash: SaveHash,
    /// Last-modified time of that save, in milliseconds since the Unix epoch.
    pub save_modified_unix_ms: u64,
    /// `<slot>.fablex`, if it exists and its header reads.
    pub finalized: Option<CoSaveMeta>,
    /// `<slot>.fablex.pending`, if it exists and its header reads.
    pub pending: Option<CoSaveMeta>,
    /// Headers of the other co-saves in the same folder, in a stable order.
    pub others: &'a [CoSaveMeta],
    /// How far the two clocks may disagree and still count as "written before the save".
    pub clock_slack_ms: u64,
    /// Maximum delay between writing `<slot>.fablex.pending` and the save finishing on disk
    /// for Row 3 adoption to apply.
    pub max_save_delay_ms: u64,
}

/// What to load, and how sure the pairing is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pairing {
    /// `<slot>.fablex` was written for exactly these bytes.
    Paired,
    /// Another co-save in the folder was written for exactly these bytes (the save was
    /// renamed, rotated or copied). Load `others[index]`.
    Repaired {
        /// Index into [`PairingInputs::others`].
        index: usize,
    },
    /// The last save was interrupted before its co-save could be bound. The pending file
    /// was written just before the game wrote this save: load it and bind it now.
    AdoptPending,
    /// `<slot>.fablex` exists but was written for other bytes. Load it, warn, and tell
    /// mods through `fablex.cosave.pairing()` that their data may be out of step.
    Stale {
        /// The checkpoint the stale co-save holds.
        checkpoint: u64,
    },
    /// Nothing usable: mods start with empty data for this save.
    Fresh,
}

impl Pairing {
    /// True when mod data is known to match the save's exact bytes.
    #[must_use]
    pub const fn is_exact(self) -> bool {
        matches!(self, Self::Paired | Self::Repaired { .. })
    }

    /// Converts this decision into the public [`PairingState`] label exposed to mods.
    #[must_use]
    pub const fn state(self) -> PairingState {
        match self {
            Self::Paired => PairingState::Paired,
            Self::Repaired { .. } => PairingState::Repaired,
            Self::AdoptPending => PairingState::Adopted,
            Self::Stale { .. } => PairingState::Stale,
            Self::Fresh => PairingState::Fresh,
        }
    }
}

/// Public pairing certainty reported to mods via `fablex.cosave.pairing()` and
/// `fablex.game.loaded` (`"paired"`, `"repaired"`, `"adopted"`, `"stale"`, or `"fresh"`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PairingState {
    /// The slot's co-save hash matched the save bytes.
    Paired = 0,
    /// Another co-save in the folder matched the save bytes (renamed or rotated save).
    Repaired = 1,
    /// An interrupted `.fablex.pending` co-save was adopted and bound on load.
    Adopted = 2,
    /// The slot's co-save was written for different save bytes.
    Stale = 3,
    /// No usable co-save existed (or `on_unpaired = "start_empty"` skipped a stale one).
    #[default]
    Fresh = 4,
}

impl PairingState {
    /// Lowercase string returned by `fablex.cosave.pairing()` and `fablex.game.loaded`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Paired => "paired",
            Self::Repaired => "repaired",
            Self::Adopted => "adopted",
            Self::Stale => "stale",
            Self::Fresh => "fresh",
        }
    }

    /// Numeric discriminant for atomic storage.
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Decodes a numeric discriminant stored via [`Self::as_u8`].
    #[must_use]
    pub const fn from_u8(raw: u8) -> Self {
        match raw {
            0 => Self::Paired,
            1 => Self::Repaired,
            2 => Self::Adopted,
            3 => Self::Stale,
            _ => Self::Fresh,
        }
    }
}

/// SHA-256 of a file without any bytes.
const EMPTY_SAVE_HASH: SaveHash = [
    0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f, 0xb9, 0x24,
    0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b, 0x78, 0x52, 0xb8, 0x55,
];

/// The decision table. Rows are tried in this order; the first that fits wins.
///
/// 1. The slot's own co-save matches the bytes: `Paired`.
/// 2. Another co-save matches the bytes: `Repaired`. An exact match always beats a guess.
///    With several matches the highest checkpoint wins, then the lowest index.
/// 3. A pending file exists, the slot's co-save does not match, the save is not the one the
///    pending file was about to replace, and the save was modified within
///    `[written_unix_ms - clock_slack_ms, written_unix_ms + max_save_delay_ms]`: `AdoptPending`.
/// 4. The slot's own co-save exists: `Stale`.
/// 5. Otherwise `Fresh`.
///
/// An empty save is the remains of a write that never got anywhere. All of them have the same
/// bytes, so rows 2 and 3 do not apply to one.
#[must_use]
pub fn decide(inputs: &PairingInputs<'_>) -> Pairing {
    let matches = |m: &CoSaveMeta| m.save_hash == Some(inputs.save_hash);
    if inputs.finalized.as_ref().is_some_and(matches) {
        return Pairing::Paired;
    }
    let empty = inputs.save_hash == EMPTY_SAVE_HASH;
    let repaired = inputs
        .others
        .iter()
        .enumerate()
        .filter(|(_, m)| matches(m) && !empty)
        .max_by(|(ia, a), (ib, b)| a.checkpoint.cmp(&b.checkpoint).then(ib.cmp(ia)));
    if let Some((index, _)) = repaired {
        return Pairing::Repaired { index };
    }
    if let Some(pending) = inputs.pending {
        let earliest = pending
            .written_unix_ms
            .saturating_sub(inputs.clock_slack_ms);
        let latest = pending
            .written_unix_ms
            .saturating_add(inputs.max_save_delay_ms);
        let never_written = pending.replaces == Some(inputs.save_hash);
        if !never_written
            && !empty
            && inputs.save_modified_unix_ms >= earliest
            && inputs.save_modified_unix_ms <= latest
        {
            return Pairing::AdoptPending;
        }
    }
    match inputs.finalized {
        Some(stale) => Pairing::Stale {
            checkpoint: stale.checkpoint,
        },
        None => Pairing::Fresh,
    }
}

/// What the save side does with a pending file once the game's save has stopped changing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finalize {
    /// Write `save_hash` into the pending header and rename it over `<slot>.fablex`.
    Bind(SaveHash),
    /// The game's save did not change since the pending file was written: the save failed
    /// or was cancelled. Delete the pending file and keep the old pair.
    Discard,
    /// The save is still being written (size or time changed between two looks). Try again.
    Wait,
}

/// Decides how to finish a pending co-save. `before` is the hash of the slot's save when the
/// pending file was written (`None` for a new slot); `now` is its hash on this look, `None`
/// while the file is missing or still changing.
#[must_use]
pub fn finalize(before: Option<SaveHash>, now: Option<SaveHash>) -> Finalize {
    match (before, now) {
        (_, None) => Finalize::Wait,
        (Some(old), Some(new)) if old == new => Finalize::Discard,
        (_, Some(new)) => Finalize::Bind(new),
    }
}

/// Derives the `<save_slot>.fablex.pending` path for `save_path`.
#[must_use]
pub fn pending_cosave_path_for_save(save_path: &Path) -> PathBuf {
    let sidecar = cosave_path_for_save(save_path);
    let mut os = OsString::from(sidecar.as_os_str());
    os.push(".pending");
    PathBuf::from(os)
}

/// Streams `path` in 64 KiB chunks and returns its SHA-256 digest.
pub fn hash_file_sha256(path: &Path) -> io::Result<SaveHash> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    Ok(out)
}

/// Returns the file's last-modified timestamp in milliseconds since the Unix epoch.
pub fn file_modified_unix_ms(path: &Path) -> io::Result<u64> {
    let meta = fs::metadata(path)?;
    let modified = meta.modified()?;
    Ok(modified
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u128::from(u64::MAX)) as u64))
}

/// Returns the current wall-clock time in milliseconds since the Unix epoch.
#[must_use]
pub fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u128::from(u64::MAX)) as u64)
}

/// Binds a `.fablex.pending` v3 file to `save_hash`, atomically replaces `final_path`, and
/// removes `pending_path`.
pub fn bind_pending_file(
    pending_path: &Path,
    final_path: &Path,
    save_hash: SaveHash,
) -> Result<(), CoSaveError> {
    bind_pending_inner(pending_path, final_path, save_hash, None).map(|_| ())
}

/// Binds only the validated pending snapshot selected by the caller and
/// returns the header actually written, including the updated checksum.
/// The destination must still match `previous` immediately before publication.
/// Pass `None` when no destination should exist.
pub fn bind_pending_file_checked(
    pending_path: &Path,
    final_path: &Path,
    save_hash: SaveHash,
    expected: &CoSaveHeader,
    previous: Option<&CoSaveHeader>,
) -> Result<CoSaveHeader, CoSaveError> {
    bind_pending_inner(
        pending_path,
        final_path,
        save_hash,
        Some((expected, previous)),
    )
}

fn verify_entry(path: &Path, expected: Option<&CoSaveHeader>) -> io::Result<()> {
    match (fs::symlink_metadata(path), expected) {
        (Err(err), None) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        (Ok(meta), Some(header))
            if meta.is_file()
                && CoSaveStore::read_header_from_file(path).as_ref().ok() == Some(header) =>
        {
            Ok(())
        }
        (Err(err), _) => Err(err),
        _ => Err(io::Error::other(format!(
            "Co-save entry changed: {}",
            path.display()
        ))),
    }
}

#[cfg(test)]
type BeforePublishHook = fn(&Path, &Path);

#[cfg(test)]
thread_local! {
    static BEFORE_PUBLISH: std::cell::Cell<Option<BeforePublishHook>> = const { std::cell::Cell::new(None) };
    static BEFORE_UNLINK: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
}

fn bind_pending_inner(
    pending_path: &Path,
    final_path: &Path,
    save_hash: SaveHash,
    expected: Option<(&CoSaveHeader, Option<&CoSaveHeader>)>,
) -> Result<CoSaveHeader, CoSaveError> {
    let mut bytes =
        read_file_bounded(pending_path, MAX_COSAVE_FILE_BYTES).map_err(|err| match err {
            ReadBoundedError::Io(source) => CoSaveError::Io {
                path: pending_path.to_path_buf(),
                source,
            },
            ReadBoundedError::FileTooLarge { actual, max } => {
                CoSaveError::FileTooLarge { actual, max }
            }
        })?;
    let header = CoSaveStore::read_header_from_bytes(&bytes)?;
    if header.version != COSAVE_FORMAT_VERSION {
        return Err(CoSaveError::UnsupportedVersion {
            version: header.version,
            expected: COSAVE_FORMAT_VERSION,
        });
    }
    if bytes.len() < COSAVE_V3_HEADER_LEN {
        return Err(CoSaveError::Truncated {
            detail: "pending file shorter than 160-byte v3 header",
        });
    }
    if let Some((expected, _)) = expected {
        if !header.is_pending() || &header != expected {
            return Err(CoSaveError::Io {
                path: pending_path.to_owned(),
                source: io::Error::other("Pending co-save changed before binding"),
            });
        }
        CoSaveStore::from_bytes(&bytes)?;
    }
    let new_flags = header.flags & !COSAVE_FLAG_PENDING;
    bytes[6..8].copy_from_slice(&new_flags.to_le_bytes());
    bytes[56..88].copy_from_slice(&save_hash);
    let header_crc = crc32_ieee(&bytes[0..156]);
    bytes[156..160].copy_from_slice(&header_crc.to_le_bytes());

    let bound = CoSaveStore::read_header_from_bytes(&bytes)?;
    atomic_write_file_checked(final_path, &bytes, || {
        if let Some((pending, previous)) = expected {
            #[cfg(test)]
            if let Some(replace) = BEFORE_PUBLISH.take() {
                replace(pending_path, final_path);
            }
            verify_entry(pending_path, Some(pending))?;
            verify_entry(final_path, previous)?;
        }
        Ok(())
    })
    .map_err(|source| CoSaveError::Io {
        path: final_path.to_path_buf(),
        source,
    })?;
    if let Some((pending, _)) = expected {
        #[cfg(test)]
        if let Some(replace) = BEFORE_UNLINK.take() {
            replace(pending_path);
        }
        verify_entry(pending_path, Some(pending)).map_err(|source| CoSaveError::Io {
            path: pending_path.to_owned(),
            source,
        })?;
    }
    if let Err(err) = fs::remove_file(pending_path) {
        if err.kind() != io::ErrorKind::NotFound {
            return Err(CoSaveError::Io {
                path: pending_path.to_path_buf(),
                source: err,
            });
        }
    }
    Ok(bound)
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: SaveHash = [0xAA; 32];
    const B: SaveHash = [0xBB; 32];

    #[test]
    fn an_empty_save_matches_no_other_cosave() {
        let hash = hash_file_sha256(tempfile::NamedTempFile::new().unwrap().path()).unwrap();
        assert_eq!(hash, EMPTY_SAVE_HASH);
        let others = [meta(1, Some(hash), 10_000)];
        let mut torn = inputs(None, Some(meta(2, None, 10_000)), &others);
        torn.save_hash = hash;
        assert_eq!(decide(&torn), Pairing::Fresh);
    }

    fn meta(checkpoint: u64, save_hash: Option<SaveHash>, written: u64) -> CoSaveMeta {
        CoSaveMeta {
            lineage: 7,
            checkpoint,
            save_hash,
            replaces: None,
            written_unix_ms: written,
        }
    }

    fn inputs<'a>(
        finalized: Option<CoSaveMeta>,
        pending: Option<CoSaveMeta>,
        others: &'a [CoSaveMeta],
    ) -> PairingInputs<'a> {
        PairingInputs {
            save_hash: A,
            save_modified_unix_ms: 10_000,
            finalized,
            pending,
            others,
            clock_slack_ms: DEFAULT_CLOCK_SLACK_MS,
            max_save_delay_ms: DEFAULT_MAX_SAVE_DELAY_MS,
        }
    }

    #[test]
    fn row_1_the_slots_own_co_save_matches() {
        let i = inputs(
            Some(meta(4, Some(A), 9_000)),
            Some(meta(5, None, 9_500)),
            &[],
        );
        assert_eq!(decide(&i), Pairing::Paired);
        assert!(decide(&i).is_exact());
    }

    #[test]
    fn row_2_a_renamed_save_finds_its_co_save_by_content() {
        let others = [
            meta(2, Some(B), 1),
            meta(3, Some(A), 2),
            meta(6, Some(A), 3),
        ];
        let i = inputs(
            Some(meta(9, Some(B), 9_000)),
            Some(meta(10, None, 9_500)),
            &others,
        );
        // The exact match wins over the pending file, and the newest checkpoint wins.
        assert_eq!(decide(&i), Pairing::Repaired { index: 2 });
    }

    #[test]
    fn row_3_an_interrupted_save_adopts_the_pending_file() {
        let i = inputs(
            Some(meta(4, Some(B), 5_000)),
            Some(meta(5, None, 9_500)),
            &[],
        );
        assert_eq!(decide(&i), Pairing::AdoptPending);
        // A new slot has no finalized co-save at all.
        let i = inputs(None, Some(meta(1, None, 11_500)), &[]);
        assert_eq!(decide(&i), Pairing::AdoptPending); // inside the 2 s slack
    }

    #[test]
    fn row_3_does_not_adopt_a_multi_day_old_aborted_pending_file() {
        // Pending file was left behind 2 days ago (aborted save), and a brand-new vanilla
        // save was just written to the same slot: must NOT adopt the ancient pending file.
        let two_days_ms = 2 * 24 * 60 * 60 * 1000;
        let i = PairingInputs {
            save_hash: A,
            save_modified_unix_ms: 10_000 + two_days_ms,
            finalized: Some(meta(4, Some(B), 5_000)),
            pending: Some(meta(5, None, 9_500)),
            others: &[],
            clock_slack_ms: DEFAULT_CLOCK_SLACK_MS,
            max_save_delay_ms: DEFAULT_MAX_SAVE_DELAY_MS,
        };
        assert_eq!(decide(&i), Pairing::Stale { checkpoint: 4 });

        let no_finalized = PairingInputs {
            finalized: None,
            ..i
        };
        assert_eq!(decide(&no_finalized), Pairing::Fresh);
    }

    #[test]
    fn row_4_a_pending_file_newer_than_the_save_is_not_adopted() {
        let i = inputs(
            Some(meta(4, Some(B), 5_000)),
            Some(meta(5, None, 60_000)),
            &[],
        );
        assert_eq!(decide(&i), Pairing::Stale { checkpoint: 4 });
        assert!(!decide(&i).is_exact());
    }

    #[test]
    fn row_3_does_not_adopt_a_pending_file_whose_save_never_happened() {
        // The save on disk is still the one the pending checkpoint was about to replace,
        // and the slot's own co-save is missing: the pending data is from the future.
        let pending = CoSaveMeta {
            replaces: Some(A),
            ..meta(5, None, 9_500)
        };
        assert_eq!(decide(&inputs(None, Some(pending), &[])), Pairing::Fresh);
    }

    #[test]
    fn row_5_nothing_usable() {
        assert_eq!(decide(&inputs(None, None, &[])), Pairing::Fresh);
        assert_eq!(
            decide(&inputs(None, Some(meta(1, None, 60_000)), &[])),
            Pairing::Fresh
        );
    }

    #[test]
    fn a_pending_file_is_bound_discarded_or_left_to_wait() {
        assert_eq!(finalize(Some(B), Some(A)), Finalize::Bind(A));
        assert_eq!(finalize(None, Some(A)), Finalize::Bind(A));
        assert_eq!(finalize(Some(A), Some(A)), Finalize::Discard);
        assert_eq!(finalize(Some(A), None), Finalize::Wait);
    }

    #[test]
    fn checked_publication_preserves_replacements_and_cleans_temps() {
        fn replace(path: &Path) {
            let mut store = CoSaveStore::new();
            store.set_checkpoint(99);
            store.set_pending(path.extension().unwrap() == "pending");
            store.save_to_file(path).unwrap();
        }
        for (change_pending, existing) in [(true, true), (false, true), (false, false)] {
            let dir = tempfile::tempdir().unwrap();
            let pending = dir.path().join("slot.fablex.pending");
            let destination = dir.path().join("slot.fablex");
            let mut store = CoSaveStore::new();
            if existing {
                store.save_to_file(&destination).unwrap();
            }
            let previous = CoSaveStore::read_header_from_file(&destination).ok();
            store.set_pending(true);
            store.save_to_file(&pending).unwrap();
            let selected = CoSaveStore::read_header_from_file(&pending).unwrap();
            if change_pending {
                BEFORE_PUBLISH.set(Some(|pending, _| replace(pending)));
            } else {
                BEFORE_PUBLISH.set(Some(|_, destination| replace(destination)));
            }
            assert!(bind_pending_file_checked(
                &pending,
                &destination,
                A,
                &selected,
                previous.as_ref()
            )
            .is_err());
            assert!(BEFORE_PUBLISH.get().is_none());
            let after = CoSaveStore::read_header_from_file(&destination).unwrap();
            let leftover = CoSaveStore::read_header_from_file(&pending).unwrap();
            if change_pending {
                assert_eq!(Some(after), previous);
                assert_eq!(leftover.checkpoint, 99);
            } else {
                assert_eq!(after.checkpoint, 99);
                assert_eq!(leftover, selected);
            }
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
        }
    }

    #[test]
    fn checked_bind_keeps_new_pending_after_publication() {
        let dir = tempfile::tempdir().unwrap();
        let pending = dir.path().join("slot.fablex.pending");
        let destination = dir.path().join("slot.fablex");
        let mut store = CoSaveStore::new();
        store.set_pending(true);
        store.save_to_file(&pending).unwrap();
        let selected = CoSaveStore::read_header_from_file(&pending).unwrap();
        BEFORE_UNLINK.set(Some(|path| {
            let mut replacement = CoSaveStore::new();
            replacement.set_pending(true);
            replacement.set_checkpoint(99);
            replacement.save_to_file(path).unwrap();
        }));
        assert!(bind_pending_file_checked(&pending, &destination, A, &selected, None).is_err());
        assert_eq!(
            CoSaveStore::load_from_file(&destination)
                .unwrap()
                .save_hash(),
            Some(A)
        );
        assert_eq!(
            CoSaveStore::read_header_from_file(&pending)
                .unwrap()
                .checkpoint,
            99
        );
    }

    #[test]
    fn checked_bind_rejects_a_different_valid_pending_body() {
        let dir = tempfile::TempDir::new().unwrap();
        let pending = dir.path().join("slot.fablex.pending");
        let destination = dir.path().join("slot.fablex");
        let mut store = CoSaveStore::new();
        store.set_pending(true);
        store.scoped_mut("mod_a").unwrap().set("k", b"a").unwrap();
        store.save_to_file(&pending).unwrap();
        let selected = CoSaveStore::read_header_from_file(&pending).unwrap();
        store.scoped_mut("mod_a").unwrap().set("k", b"b").unwrap();
        store.save_to_file(&pending).unwrap();
        let replacement = fs::read(&pending).unwrap();
        assert!(bind_pending_file_checked(&pending, &destination, A, &selected, None).is_err());
        assert!(!destination.exists());
        assert_eq!(fs::read(&pending).unwrap(), replacement);
        let current = CoSaveStore::read_header_from_file(&pending).unwrap();
        let bound = bind_pending_file_checked(&pending, &destination, A, &current, None).unwrap();
        assert_eq!(
            bound,
            CoSaveStore::load_from_file_with_header(&destination)
                .unwrap()
                .0
        );
    }

    #[test]
    fn bind_pending_file_clears_pending_flag_and_writes_hash() {
        let dir = tempfile::TempDir::new().unwrap();
        let save = dir.path().join("slot1.sav");
        let pending = pending_cosave_path_for_save(&save);
        let final_path = cosave_path_for_save(&save);
        assert_eq!(pending, dir.path().join("slot1.fablex.pending"));

        let mut store = CoSaveStore::new();
        store.set_lineage(42);
        store.set_checkpoint(3);
        store.set_written_unix_ms(1_700_000_000_000);
        store.set_pending(true);
        store.scoped_mut("mod_a").unwrap().set("k", b"v").unwrap();
        store.save_to_file(&pending).unwrap();

        let before_hdr = CoSaveStore::read_header_from_file(&pending).unwrap();
        assert!(before_hdr.is_pending());
        assert_eq!(before_hdr.save_hash, None);

        bind_pending_file(&pending, &final_path, A).unwrap();
        assert!(!pending.exists());
        assert!(final_path.is_file());

        let after_hdr = CoSaveStore::read_header_from_file(&final_path).unwrap();
        assert!(!after_hdr.is_pending());
        assert_eq!(after_hdr.save_hash, Some(A));

        let loaded = CoSaveStore::load_from_file(&final_path).unwrap();
        assert_eq!(loaded.save_hash(), Some(A));
        assert!(!loaded.is_pending());
        assert_eq!(
            loaded.scoped("mod_a").unwrap().get("k").unwrap(),
            Some(&b"v"[..])
        );
    }
}
