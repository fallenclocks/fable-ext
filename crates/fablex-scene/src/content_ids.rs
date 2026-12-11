//! Stable engine numbers for mod content (the content ID ledger).
//!
//! Engines name items by number. Skyrim derives those numbers from the load order, so
//! reordering mods breaks saves. FableExt instead picks each number from the full ID:
//!
//! 1. A number the ledger already holds for the ID is reused, always.
//! 2. Otherwise the first choice is a hash of the full ID inside the range the engine bridge
//!    reserves for mod content, so the same ID gets the same number on every machine and in
//!    any load order.
//! 3. A number already taken (by another ID, a tombstone, or the base game) moves to the
//!    next free slot, and the result is written to the ledger so it never changes again.
//!
//! Rows of mods that are no longer installed stay in the ledger as tombstones, so their
//! numbers are never handed to a different item while an old save may still hold them.
//! Each co-save keeps the rows its save uses ([`ContentIdLedger::rows_for`]); on load,
//! [`ContentIdLedger::reconcile`] imports rows the ledger lacks and reports any mismatch.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

/// File name of the ledger inside `<mods dir>/_runtime/`.
pub const LEDGER_FILE: &str = "content_ids.json";
/// Ledger file format version.
pub const LEDGER_VERSION: u32 = 1;

pub use fablex_bridge_api::RawIdRange;

/// Why an ID could not get a number.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AllocError {
    /// Every slot in the reserved range is taken.
    #[error("the content ID range is full ({0} slots)")]
    RangeFull(u64),
    /// The reserved range is empty.
    #[error("the engine reserved no content ID range")]
    EmptyRange,
}

/// A row a save holds that disagrees with this machine's ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LedgerMismatch {
    /// Full content ID.
    pub id: String,
    /// Number the save used.
    pub saved: u32,
    /// Number this machine's ledger holds, if any.
    pub ledger: Option<u32>,
    /// ID that holds the saved number in this ledger, if another ID does.
    pub taken_by: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct LedgerFile {
    version: u32,
    ids: BTreeMap<String, u32>,
}

/// Map from full content ID to engine number, kept for the life of the install.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContentIdLedger {
    ids: BTreeMap<String, u32>,
    by_raw: BTreeMap<u32, String>,
    dirty: bool,
}

/// FNV-1a 32-bit hash, the first-choice slot for an ID. Frozen: changing it moves every
/// number that was never written to a ledger.
#[must_use]
pub fn first_choice(id: &str, range: RawIdRange) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in id.as_bytes() {
        h ^= u32::from(*b);
        h = h.wrapping_mul(0x0100_0193);
    }
    let offset = u64::from(h) % range.len();
    range.first + offset as u32
}

impl ContentIdLedger {
    /// An empty ledger.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads the ledger file, or returns an empty ledger when it does not exist.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::new()),
            Err(e) => return Err(format!("read {}: {e}", path.display())),
        };
        let file: LedgerFile =
            serde_json::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))?;
        if file.version != LEDGER_VERSION {
            return Err(format!(
                "{} has version {}, this FableExt reads version {LEDGER_VERSION}",
                path.display(),
                file.version
            ));
        }
        let mut ledger = Self::new();
        for (id, raw) in file.ids {
            if let Some(other) = ledger.by_raw.get(&raw) {
                return Err(format!(
                    "{} gives number {raw:#x} to both '{other}' and '{id}'",
                    path.display()
                ));
            }
            ledger.by_raw.insert(raw, id.clone());
            ledger.ids.insert(id, raw);
        }
        Ok(ledger)
    }

    /// Writes the ledger atomically (temporary file, then rename).
    pub fn save(&mut self, path: &Path) -> Result<(), String> {
        let file = LedgerFile {
            version: LEDGER_VERSION,
            ids: self.ids.clone(),
        };
        let text = serde_json::to_string_pretty(&file).map_err(|e| e.to_string())?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text).map_err(|e| format!("write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("replace {}: {e}", path.display()))?;
        self.dirty = false;
        Ok(())
    }

    /// Whether rows were added since the last load or save.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Number held for `id`.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<u32> {
        self.ids.get(id).copied()
    }

    /// ID holding `raw`.
    #[must_use]
    pub fn id_for(&self, raw: u32) -> Option<&str> {
        self.by_raw.get(&raw).map(String::as_str)
    }

    /// Number of rows, tombstones included.
    #[must_use]
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// Whether the ledger has no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// Gives every ID in `ids` a number, reusing ledger rows. `reserved` are numbers that must
    /// never be handed out (the base game's own items, for example). IDs are processed in
    /// sorted order so probing is deterministic for a given ledger.
    pub fn allocate<'a>(
        &mut self,
        ids: impl IntoIterator<Item = &'a str>,
        range: RawIdRange,
        reserved: &BTreeSet<u32>,
    ) -> Result<BTreeMap<String, u32>, AllocError> {
        if range.is_empty() {
            return Err(AllocError::EmptyRange);
        }
        let sorted: BTreeSet<&str> = ids.into_iter().collect();
        let mut out = BTreeMap::new();
        for id in sorted {
            if let Some(raw) = self.get(id) {
                out.insert(id.to_owned(), raw);
                continue;
            }
            let start = first_choice(id, range);
            let mut raw = start;
            let mut tries: u64 = 0;
            while self.by_raw.contains_key(&raw) || reserved.contains(&raw) {
                tries += 1;
                if tries >= range.len() {
                    return Err(AllocError::RangeFull(range.len()));
                }
                raw = if raw == range.last {
                    range.first
                } else {
                    raw + 1
                };
            }
            self.ids.insert(id.to_owned(), raw);
            self.by_raw.insert(raw, id.to_owned());
            self.dirty = true;
            out.insert(id.to_owned(), raw);
        }
        Ok(out)
    }

    /// Rows for `ids`, for storing in a co-save.
    #[must_use]
    pub fn rows_for<'a>(&self, ids: impl IntoIterator<Item = &'a str>) -> BTreeMap<String, u32> {
        ids.into_iter()
            .filter_map(|id| self.get(id).map(|raw| (id.to_owned(), raw)))
            .collect()
    }

    /// Compares a save's rows with the ledger. A row the ledger lacks is imported when its
    /// number is free; every other disagreement is returned.
    pub fn reconcile(&mut self, saved: &BTreeMap<String, u32>) -> Vec<LedgerMismatch> {
        let mut out = Vec::new();
        for (id, &raw) in saved {
            match self.get(id) {
                Some(have) if have == raw => {}
                Some(have) => out.push(LedgerMismatch {
                    id: id.clone(),
                    saved: raw,
                    ledger: Some(have),
                    taken_by: self.id_for(raw).map(str::to_owned),
                }),
                None => {
                    if let Some(other) = self.id_for(raw) {
                        out.push(LedgerMismatch {
                            id: id.clone(),
                            saved: raw,
                            ledger: None,
                            taken_by: Some(other.to_owned()),
                        });
                    } else {
                        self.ids.insert(id.clone(), raw);
                        self.by_raw.insert(raw, id.clone());
                        self.dirty = true;
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: RawIdRange = RawIdRange {
        first: 0xF300_0000,
        last: 0xF3FF_FFFF,
    };

    #[test]
    fn same_id_same_number_in_any_order() {
        let mut a = ContentIdLedger::new();
        let mut b = ContentIdLedger::new();
        let x = a
            .allocate(["m:a", "m:b", "n:c"], R, &BTreeSet::new())
            .unwrap();
        let y = b
            .allocate(["n:c", "m:b", "m:a"], R, &BTreeSet::new())
            .unwrap();
        assert_eq!(x, y);
        assert_eq!(x["m:a"], first_choice("m:a", R));
    }

    #[test]
    fn collisions_probe_and_stick() {
        let tiny = RawIdRange {
            first: 10,
            last: 12,
        };
        let mut l = ContentIdLedger::new();
        let got = l
            .allocate(["a:x", "a:y", "a:z"], tiny, &BTreeSet::new())
            .unwrap();
        let nums: BTreeSet<u32> = got.values().copied().collect();
        assert_eq!(nums, BTreeSet::from([10, 11, 12]));
        assert!(matches!(
            l.allocate(["a:w"], tiny, &BTreeSet::new()),
            Err(AllocError::RangeFull(3))
        ));
        // Existing rows never move, even when reserved numbers change.
        let again = l
            .allocate(["a:x"], tiny, &BTreeSet::from([got["a:x"]]))
            .unwrap();
        assert_eq!(again["a:x"], got["a:x"]);
    }

    #[test]
    fn reserved_numbers_are_skipped() {
        let tiny = RawIdRange { first: 1, last: 4 };
        let mut l = ContentIdLedger::new();
        let first = first_choice("m:a", tiny);
        let got = l.allocate(["m:a"], tiny, &BTreeSet::from([first])).unwrap();
        assert_ne!(got["m:a"], first);
    }

    #[test]
    fn tombstones_keep_numbers_out_of_reuse() {
        let tiny = RawIdRange { first: 1, last: 2 };
        let mut l = ContentIdLedger::new();
        l.allocate(["gone:a"], tiny, &BTreeSet::new()).unwrap();
        let held = l.get("gone:a").unwrap();
        let got = l.allocate(["new:b"], tiny, &BTreeSet::new()).unwrap();
        assert_ne!(got["new:b"], held);
    }

    #[test]
    fn save_load_round_trip_and_reconcile() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("_runtime").join(LEDGER_FILE);
        let mut l = ContentIdLedger::new();
        l.allocate(["m:a", "m:b"], R, &BTreeSet::new()).unwrap();
        assert!(l.is_dirty());
        l.save(&path).unwrap();
        let mut back = ContentIdLedger::load(&path).unwrap();
        assert_eq!(
            back,
            ContentIdLedger {
                dirty: false,
                ..l.clone()
            }
        );
        let a = back.get("m:a").unwrap();

        let saved = BTreeMap::from([
            ("m:a".to_owned(), a),             // agrees
            ("old:x".to_owned(), 0xF300_0001), // imported
            ("m:b".to_owned(), a),             // disagrees, number taken by m:a
        ]);
        let bad = back.reconcile(&saved);
        assert_eq!(back.get("old:x"), Some(0xF300_0001));
        assert_eq!(bad.len(), 1);
        assert_eq!(bad[0].id, "m:b");
        assert_eq!(bad[0].taken_by.as_deref(), Some("m:a"));
    }

    #[test]
    fn duplicate_numbers_in_file_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(LEDGER_FILE);
        std::fs::write(&path, r#"{"version":1,"ids":{"a:x":5,"a:y":5}}"#).unwrap();
        assert!(ContentIdLedger::load(&path).unwrap_err().contains("both"));
        assert!(ContentIdLedger::load(&dir.path().join("missing.json"))
            .unwrap()
            .is_empty());
    }
}
