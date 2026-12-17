//! Stable engine numbers for mod content (the content ID ledger, format version 2).
//!
//! Engines name items, world flags, and other records by number. Skyrim derives those
//! numbers from the load order, so reordering mods breaks saves. FableExt instead keeps a
//! persistent ledger (`_runtime/content_ids.json`):
//!
//! 1. Full IDs (`<mod_id>:<name>`) are unique across all kinds; each row stores its `kind`,
//!    assigned 64-bit `raw` number, and optional `tombstone` flag.
//! 2. Each `kind` declares an [`IdScheme`] (`range_u32` or `hash_u64`):
//!    - `range_u32`: reuses existing rows, otherwise picks a frozen FNV-1a32 [`first_choice`]
//!      inside `[first, last]` and probes linearly past taken/reserved/tombstoned slots.
//!    - `hash_u64`: computes a deterministic 64-bit hash (`fnv1a64`); a collision with a
//!      different ID is reported as [`AllocError::HashCollision`].
//! 3. When the engine bridge's range or scheme changes (for example when the real game's
//!    range replaces the placeholder), [`ContentIdLedger::reconcile_scheme`] reallocates
//!    every ID of that kind cleanly and reports a [`SchemeReallocation`] (`FX-W248`).
//! 4. Version 1 ledger files load seamlessly as `"item"` entries in
//!    [`fablex_bridge_api::PLACEHOLDER_CONTENT_RANGE`] and upgrade to version 2 on save.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

/// File name of the ledger inside `<mods dir>/_runtime/`.
pub const LEDGER_FILE: &str = "content_ids.json";
/// Current ledger file format version (`2`).
pub const LEDGER_VERSION: u32 = 2;
/// Legacy ledger format version (`1`), still readable and upgraded on save.
pub const LEDGER_VERSION_V1: u32 = 1;
/// Default kind name for item records and upgraded v1 rows.
pub const KIND_ITEM: &str = "item";

pub use fablex_bridge_api::{IdScheme, RawIdRange, PLACEHOLDER_CONTENT_RANGE};

/// Why an ID could not get a number.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AllocError {
    /// Every slot in the reserved range is taken.
    #[error("the content ID range is full ({0} slots)")]
    RangeFull(u64),
    /// The reserved range is empty.
    #[error("the engine reserved no content ID range")]
    EmptyRange,
    /// Two distinct IDs mapped to the same 64-bit hash under `hash_u64`.
    #[error("hash collision on {hash:#018x} between '{existing}' and '{id}'")]
    HashCollision {
        /// New ID being allocated.
        id: String,
        /// Existing ID already holding `hash`.
        existing: String,
        /// Colliding 64-bit hash value.
        hash: u64,
    },
    /// A full ID is already registered under a different kind (Rule 2).
    #[error("content ID '{id}' is already registered as kind '{existing_kind}', cannot register as '{requested_kind}'")]
    KindConflict {
        /// Full content ID.
        id: String,
        /// Kind already stored in the ledger.
        existing_kind: String,
        /// Conflicting kind requested.
        requested_kind: String,
    },
    /// Unknown hash algorithm name inside [`IdScheme::HashU64`].
    #[error("unsupported hash_u64 algorithm '{0}' (expected 'fnv1a64')")]
    UnsupportedAlgorithm(String),
}

/// One row stored in the v2 content ID ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerEntry {
    /// Content kind (for example `"item"` or `"world_flag"`).
    pub kind: String,
    /// Engine number (32-bit values are zero-extended to `u64`).
    pub raw: u64,
    /// When `true`, the owning mod is no longer installed; the number stays reserved.
    #[serde(default, skip_serializing_if = "is_false")]
    pub tombstone: bool,
}

const fn is_false(b: &bool) -> bool {
    !*b
}

/// Summary returned by [`ContentIdLedger::reconcile_scheme`] when a kind's scheme or range
/// changed and its rows were reallocated (`FX-W248`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemeReallocation {
    /// Content kind whose scheme changed.
    pub kind: String,
    /// Previous scheme recorded in the ledger, if any.
    pub previous_scheme: Option<IdScheme>,
    /// New scheme declared by the bridge.
    pub new_scheme: IdScheme,
    /// Number of existing IDs reallocated under the new scheme.
    pub reallocated_count: usize,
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
struct LedgerFileV1 {
    version: u32,
    ids: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct LedgerFileV2 {
    version: u32,
    #[serde(default)]
    schemes: BTreeMap<String, IdScheme>,
    #[serde(default)]
    ids: BTreeMap<String, LedgerEntry>,
}

/// Map from full content ID to engine number, kept for the life of the install.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContentIdLedger {
    schemes: BTreeMap<String, IdScheme>,
    ids: BTreeMap<String, LedgerEntry>,
    by_raw: BTreeMap<(String, u64), String>,
    dirty: bool,
}

/// FNV-1a 32-bit hash, the first-choice slot for a `range_u32` ID. Frozen: changing it
/// moves every number that was never written to a ledger.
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

/// FNV-1a 64-bit hash used by [`IdScheme::HashU64`] (`"fnv1a64"`). Frozen.
#[must_use]
pub fn fnv1a64(id: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in id.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn compute_hash_u64(algorithm: &str, id: &str) -> Result<u64, AllocError> {
    match algorithm {
        "fnv1a64" => Ok(fnv1a64(id)),
        other => Err(AllocError::UnsupportedAlgorithm(other.to_owned())),
    }
}

impl ContentIdLedger {
    /// An empty ledger.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads a version 1 or version 2 ledger file, or returns an empty ledger when missing.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::new()),
            Err(e) => return Err(format!("read {}: {e}", path.display())),
        };
        let raw_val: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))?;
        let version = raw_val
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| format!("parse {}: missing integer 'version'", path.display()))?;

        match version {
            LEDGER_VERSION_V1 => {
                let file: LedgerFileV1 = serde_json::from_value(raw_val)
                    .map_err(|e| format!("parse {}: {e}", path.display()))?;
                let mut ledger = Self::new();
                if !file.ids.is_empty() {
                    ledger.schemes.insert(
                        KIND_ITEM.to_owned(),
                        IdScheme::range_u32(PLACEHOLDER_CONTENT_RANGE),
                    );
                }
                for (id, raw) in file.ids {
                    let key = (KIND_ITEM.to_owned(), u64::from(raw));
                    if let Some(other) = ledger.by_raw.get(&key) {
                        return Err(format!(
                            "{} gives number {raw:#x} to both '{other}' and '{id}'",
                            path.display()
                        ));
                    }
                    ledger.by_raw.insert(key, id.clone());
                    ledger.ids.insert(
                        id,
                        LedgerEntry {
                            kind: KIND_ITEM.to_owned(),
                            raw: u64::from(raw),
                            tombstone: false,
                        },
                    );
                }
                Ok(ledger)
            }
            LEDGER_VERSION => {
                let file: LedgerFileV2 = serde_json::from_value(raw_val)
                    .map_err(|e| format!("parse {}: {e}", path.display()))?;
                let mut ledger = Self::new();
                ledger.schemes = file.schemes;
                for (id, entry) in file.ids {
                    if entry.kind.is_empty() {
                        return Err(format!(
                            "{}: entry '{id}' has an empty kind",
                            path.display()
                        ));
                    }
                    let key = (entry.kind.clone(), entry.raw);
                    if let Some(other) = ledger.by_raw.get(&key) {
                        return Err(format!(
                            "{} gives number {:#x} (kind '{}') to both '{other}' and '{id}'",
                            path.display(),
                            entry.raw,
                            entry.kind
                        ));
                    }
                    ledger.by_raw.insert(key, id.clone());
                    ledger.ids.insert(id, entry);
                }
                Ok(ledger)
            }
            other => Err(format!(
                "{} has version {other}, this FableExt reads versions {LEDGER_VERSION_V1} and {LEDGER_VERSION}",
                path.display()
            )),
        }
    }

    /// Writes the ledger atomically in format version 2 (temporary file, then rename).
    pub fn save(&mut self, path: &Path) -> Result<(), String> {
        let file = LedgerFileV2 {
            version: LEDGER_VERSION,
            schemes: self.schemes.clone(),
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

    /// Whether rows or schemes changed since the last load or save.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Returns the full v2 [`LedgerEntry`] for `id`, if present.
    #[must_use]
    pub fn entry(&self, id: &str) -> Option<&LedgerEntry> {
        self.ids.get(id)
    }

    /// Returns the recorded [`IdScheme`] for `kind`, if any.
    #[must_use]
    pub fn scheme(&self, kind: &str) -> Option<&IdScheme> {
        self.schemes.get(kind)
    }

    /// 32-bit engine number held for `id` (returns `None` if absent or > `u32::MAX`).
    #[must_use]
    pub fn get(&self, id: &str) -> Option<u32> {
        self.ids.get(id).and_then(|e| u32::try_from(e.raw).ok())
    }

    /// 64-bit engine number held for `id`.
    #[must_use]
    pub fn get_u64(&self, id: &str) -> Option<u64> {
        self.ids.get(id).map(|e| e.raw)
    }

    /// ID holding `raw` under [`KIND_ITEM`].
    #[must_use]
    pub fn id_for(&self, raw: u32) -> Option<&str> {
        self.id_for_kind(KIND_ITEM, u64::from(raw))
    }

    /// ID holding `raw` under `kind`.
    #[must_use]
    pub fn id_for_kind(&self, kind: &str, raw: u64) -> Option<&str> {
        self.by_raw.get(&(kind.to_owned(), raw)).map(String::as_str)
    }

    /// Number of rows across all kinds, tombstones included.
    #[must_use]
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// Whether the ledger has no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// Marks rows of `kind` that are not in `active_ids` as tombstones, and clears the
    /// tombstone flag for rows that are active again.
    pub fn sync_tombstones(&mut self, kind: &str, active_ids: &BTreeSet<String>) {
        for (id, entry) in &mut self.ids {
            if entry.kind == kind {
                let should_tombstone = !active_ids.contains(id);
                if entry.tombstone != should_tombstone {
                    entry.tombstone = should_tombstone;
                    self.dirty = true;
                }
            }
        }
    }

    /// Checks whether `kind`'s recorded scheme or range differs from `scheme` (or whether
    /// existing active rows violate `scheme`), and if so reallocates every ID of `kind`
    /// under `scheme` (Rule 5, `FX-W248`).
    pub fn reconcile_scheme<'a>(
        &mut self,
        kind: &str,
        scheme: &IdScheme,
        active_ids: impl IntoIterator<Item = &'a str>,
        reserved: &BTreeSet<u64>,
    ) -> Result<Option<SchemeReallocation>, AllocError> {
        let active: BTreeSet<String> = active_ids.into_iter().map(str::to_owned).collect();
        let existing_for_kind: Vec<(String, LedgerEntry)> = self
            .ids
            .iter()
            .filter(|(_, e)| e.kind == kind)
            .map(|(k, e)| (k.clone(), e.clone()))
            .collect();

        let previous_scheme = self.schemes.get(kind).cloned();
        let scheme_changed = previous_scheme.as_ref().is_some_and(|prev| prev != scheme);
        let rows_invalid = existing_for_kind
            .iter()
            .any(|(id, e)| !entry_fits_scheme(id, e.raw, scheme));

        if !scheme_changed && !rows_invalid {
            if previous_scheme.is_none() && (!existing_for_kind.is_empty() || !active.is_empty()) {
                self.schemes.insert(kind.to_owned(), scheme.clone());
                self.dirty = true;
            }
            return Ok(None);
        }

        // Remove all existing rows of `kind` and reallocate under `scheme`.
        let mut to_reallocate: BTreeSet<String> = active.clone();
        let mut tombstones: BTreeSet<String> = BTreeSet::new();
        for (id, entry) in &existing_for_kind {
            self.ids.remove(id);
            self.by_raw.remove(&(kind.to_owned(), entry.raw));
            if entry.tombstone && !active.contains(id) {
                tombstones.insert(id.clone());
            } else {
                to_reallocate.insert(id.clone());
            }
        }
        self.schemes.insert(kind.to_owned(), scheme.clone());
        self.dirty = true;

        let all_ids: Vec<String> = to_reallocate
            .iter()
            .chain(tombstones.iter())
            .cloned()
            .collect();
        let _ = self.allocate_kind(kind, all_ids.iter().map(String::as_str), scheme, reserved)?;
        for id in &tombstones {
            if let Some(e) = self.ids.get_mut(id) {
                e.tombstone = true;
            }
        }

        Ok(Some(SchemeReallocation {
            kind: kind.to_owned(),
            previous_scheme,
            new_scheme: scheme.clone(),
            reallocated_count: existing_for_kind.len(),
        }))
    }

    /// Gives every ID in `ids` a 32-bit number under [`KIND_ITEM`], reusing ledger rows.
    /// Kept for compatibility with `range_u32` callers.
    pub fn allocate<'a>(
        &mut self,
        ids: impl IntoIterator<Item = &'a str>,
        range: RawIdRange,
        reserved: &BTreeSet<u32>,
    ) -> Result<BTreeMap<String, u32>, AllocError> {
        let reserved_u64: BTreeSet<u64> = reserved.iter().map(|&r| u64::from(r)).collect();
        let scheme = IdScheme::range_u32(range);
        let assigned = self.allocate_kind(KIND_ITEM, ids, &scheme, &reserved_u64)?;
        Ok(assigned.into_iter().map(|(k, v)| (k, v as u32)).collect())
    }

    /// Gives every ID in `ids` an engine number under `kind` and `scheme`, reusing existing
    /// ledger rows and enforcing global full-ID uniqueness across kinds (Rule 2).
    pub fn allocate_kind<'a>(
        &mut self,
        kind: &str,
        ids: impl IntoIterator<Item = &'a str>,
        scheme: &IdScheme,
        reserved: &BTreeSet<u64>,
    ) -> Result<BTreeMap<String, u64>, AllocError> {
        if let IdScheme::RangeU32 { first, last } = *scheme {
            if (RawIdRange { first, last }).is_empty() {
                return Err(AllocError::EmptyRange);
            }
        }
        if !self.schemes.contains_key(kind) {
            self.schemes.insert(kind.to_owned(), scheme.clone());
            self.dirty = true;
        }
        let sorted: BTreeSet<&str> = ids.into_iter().collect();
        let mut out = BTreeMap::new();
        for id in sorted {
            if let Some(existing) = self.ids.get(id) {
                if existing.kind != kind {
                    return Err(AllocError::KindConflict {
                        id: id.to_owned(),
                        existing_kind: existing.kind.clone(),
                        requested_kind: kind.to_owned(),
                    });
                }
                let raw = existing.raw;
                if existing.tombstone {
                    if let Some(e) = self.ids.get_mut(id) {
                        e.tombstone = false;
                    }
                    self.dirty = true;
                }
                out.insert(id.to_owned(), raw);
                continue;
            }

            let raw: u64 = match scheme {
                IdScheme::RangeU32 { first, last } => {
                    let range = RawIdRange {
                        first: *first,
                        last: *last,
                    };
                    let start = first_choice(id, range);
                    let mut cand = start;
                    let mut tries: u64 = 0;
                    while self
                        .by_raw
                        .contains_key(&(kind.to_owned(), u64::from(cand)))
                        || reserved.contains(&u64::from(cand))
                    {
                        tries += 1;
                        if tries >= range.len() {
                            return Err(AllocError::RangeFull(range.len()));
                        }
                        cand = if cand == range.last {
                            range.first
                        } else {
                            cand + 1
                        };
                    }
                    u64::from(cand)
                }
                IdScheme::HashU64 { algorithm } => {
                    let h = compute_hash_u64(algorithm, id)?;
                    if let Some(other) = self.by_raw.get(&(kind.to_owned(), h)) {
                        return Err(AllocError::HashCollision {
                            id: id.to_owned(),
                            existing: other.clone(),
                            hash: h,
                        });
                    }
                    if reserved.contains(&h) {
                        return Err(AllocError::HashCollision {
                            id: id.to_owned(),
                            existing: "<reserved>".to_owned(),
                            hash: h,
                        });
                    }
                    h
                }
            };

            self.ids.insert(
                id.to_owned(),
                LedgerEntry {
                    kind: kind.to_owned(),
                    raw,
                    tombstone: false,
                },
            );
            self.by_raw.insert((kind.to_owned(), raw), id.to_owned());
            self.dirty = true;
            out.insert(id.to_owned(), raw);
        }
        Ok(out)
    }

    /// Rows for `ids`, for storing in a co-save (32-bit item rows).
    #[must_use]
    pub fn rows_for<'a>(&self, ids: impl IntoIterator<Item = &'a str>) -> BTreeMap<String, u32> {
        ids.into_iter()
            .filter_map(|id| self.get(id).map(|raw| (id.to_owned(), raw)))
            .collect()
    }

    /// Compares a save's 32-bit item rows with the ledger. A row the ledger lacks is
    /// imported when its number is free; every other disagreement is returned.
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
                        self.ids.insert(
                            id.clone(),
                            LedgerEntry {
                                kind: KIND_ITEM.to_owned(),
                                raw: u64::from(raw),
                                tombstone: false,
                            },
                        );
                        self.by_raw
                            .insert((KIND_ITEM.to_owned(), u64::from(raw)), id.clone());
                        self.dirty = true;
                    }
                }
            }
        }
        out
    }
}

fn entry_fits_scheme(id: &str, raw: u64, scheme: &IdScheme) -> bool {
    match scheme {
        IdScheme::RangeU32 { first, last } => u32::try_from(raw).is_ok_and(|r| {
            (RawIdRange {
                first: *first,
                last: *last,
            })
            .contains(r)
        }),
        IdScheme::HashU64 { algorithm } => compute_hash_u64(algorithm, id) == Ok(raw),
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
    fn v1_ledger_loads_unchanged_and_upgrades_to_v2_on_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(LEDGER_FILE);
        std::fs::write(&path, r#"{"version":1,"ids":{"oak:blade":4077001234}}"#).unwrap();

        let mut ledger = ContentIdLedger::load(&path).unwrap();
        assert_eq!(ledger.get("oak:blade"), Some(4077001234));
        assert_eq!(ledger.entry("oak:blade").unwrap().kind, KIND_ITEM);

        ledger.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["version"], 2);
        assert_eq!(v["ids"]["oak:blade"]["kind"], "item");
        assert_eq!(v["ids"]["oak:blade"]["raw"], 4077001234u64);
    }

    #[test]
    fn hash_u64_scheme_computes_fnv1a64_and_reports_collisions_and_kind_conflicts() {
        let mut l = ContentIdLedger::new();
        let scheme = IdScheme::fnv1a64();
        let got = l
            .allocate_kind("world_flag", ["oak:forge_lit"], &scheme, &BTreeSet::new())
            .unwrap();
        assert_eq!(got["oak:forge_lit"], fnv1a64("oak:forge_lit"));

        // Global ID uniqueness across kinds (Rule 2).
        let err = l
            .allocate_kind(
                "item",
                ["oak:forge_lit"],
                &IdScheme::range_u32(R),
                &BTreeSet::new(),
            )
            .unwrap_err();
        assert!(matches!(err, AllocError::KindConflict { .. }));

        // Reserved hash collision reported cleanly.
        let target_hash = fnv1a64("oak:other_flag");
        let err = l
            .allocate_kind(
                "world_flag",
                ["oak:other_flag"],
                &scheme,
                &BTreeSet::from([target_hash]),
            )
            .unwrap_err();
        assert!(matches!(err, AllocError::HashCollision { hash, .. } if hash == target_hash));
    }

    #[test]
    fn rule_5_range_change_reallocates_all_ids_cleanly() {
        let old_range = RawIdRange {
            first: 0xF300_0000,
            last: 0xF300_FFFF,
        };
        let new_range = RawIdRange {
            first: 0xA100_0000,
            last: 0xA100_FFFF,
        };
        let mut l = ContentIdLedger::new();
        l.allocate(["oak:blade", "oak:shield"], old_range, &BTreeSet::new())
            .unwrap();
        assert!(old_range.contains(l.get("oak:blade").unwrap()));

        let realloc = l
            .reconcile_scheme(
                KIND_ITEM,
                &IdScheme::range_u32(new_range),
                ["oak:blade", "oak:shield"],
                &BTreeSet::new(),
            )
            .unwrap()
            .expect("expected reallocation on range change");
        assert_eq!(realloc.reallocated_count, 2);
        assert!(new_range.contains(l.get("oak:blade").unwrap()));
        assert!(new_range.contains(l.get("oak:shield").unwrap()));

        // Second check under the same range does nothing.
        assert!(l
            .reconcile_scheme(
                KIND_ITEM,
                &IdScheme::range_u32(new_range),
                ["oak:blade", "oak:shield"],
                &BTreeSet::new(),
            )
            .unwrap()
            .is_none());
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
