//! Content-addressed BLAKE3 cache, digest memo, and boot-age pruning (`F-70`).
//!
//! Only four things ever touch disk under `_runtime/cache/` (architecture plan §6.1, D11):
//! 1. Whole documents authored by a mod (never decrypted or game-derived bytes).
//! 2. Patch plans (`fablex.patch-plan/1`: selectors and operands, zero game bytes).
//! 3. The game's own data files with patches applied, when the original is a plain file on this
//!    PC. Nothing that had to be decrypted is ever written, and an object that the last start
//!    did not use is deleted at the next one. The game can only open a file, so there is no way
//!    to serve these from memory yet.
//! 4. The file digest memo (`digest_memo.json`: `(path, size, mtime) -> blake3`).
//!
//! Objects live under `_runtime/cache/objects/<shard>/<blake3>` written via temporary file
//! and atomic rename, verified by recomputing BLAKE3 on read (a corrupted object is deleted
//! and rebuilt), and pruned once unused for more than [`MAX_UNUSED_BOOTS`] boots.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::cache_prune::PruneReport;

/// Schema identifier for `_runtime/cache/index.json`.
pub const CACHE_INDEX_SCHEMA: &str = "fablex.cache-index/1";
/// Schema identifier for `_runtime/cache/digest_memo.json`.
pub const DIGEST_MEMO_SCHEMA: &str = "fablex.digest-memo/1";
/// File name of the cache index inside `_runtime/cache/`.
pub const CACHE_INDEX_FILE: &str = "index.json";
/// File name of the digest memo inside `_runtime/cache/`.
pub const DIGEST_MEMO_FILE: &str = "digest_memo.json";
/// Subdirectory holding content-addressed objects under `_runtime/cache/`.
pub const OBJECTS_DIR_NAME: &str = "objects";
/// Entries unused for more than this many boots are pruned.
pub const MAX_UNUSED_BOOTS: u64 = 10;

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Kind of artifact permitted in the on-disk content-addressed cache (D11).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CachedKind {
    /// Compiled `fablex.patch-plan/1` JSON (selectors + operands; zero game bytes).
    PatchPlan,
    /// Whole document authored by a mod (serialized without any game-derived bytes).
    AuthoredDoc,
    /// One of the game's own plain files with patches applied. Kept only while it is in use.
    PatchedGameFile,
}

/// Computes the lowercase 64-hex BLAKE3 digest of `bytes`.
#[must_use]
pub fn blake3_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// Computes the lowercase 64-hex BLAKE3 digest of `path` by streaming it in small chunks
/// without allocating the entire file on the heap.
pub fn blake3_file_hex(path: &Path) -> io::Result<String> {
    // `update_reader` streams through a small internal buffer, so no large stack array runs
    // inside the game process.
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(fs::File::open(path)?)?;
    Ok(hasher.finalize().to_hex().to_string())
}

fn is_valid_blake3_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn file_stat_key(path: &Path) -> io::Result<(u64, u64)> {
    let meta = fs::metadata(path)?;
    let size = meta.len();
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    Ok((size, mtime_ms))
}

fn normalize_memo_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn atomic_write_bytes(target: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("cache");
    let tmp = target.with_file_name(format!(".{file_name}.tmp.{pid}.{seq}"));
    if let Err(err) = fs::write(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    match fs::rename(&tmp, target) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            // On Windows, renaming over an existing destination can fail with AlreadyExists.
            if target.exists() {
                let _ = fs::remove_file(target);
                if fs::rename(&tmp, target).is_ok() {
                    return Ok(());
                }
            }
            let _ = fs::remove_file(&tmp);
            Err(first_err)
        }
    }
}

/// One memoized file digest keyed by `(size, modified_unix_ms)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DigestMemoEntry {
    /// File length in bytes.
    pub size: u64,
    /// Last-modified timestamp in milliseconds since Unix epoch.
    pub modified_unix_ms: u64,
    /// Lowercase 64-hex BLAKE3 digest.
    pub blake3: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DigestMemoDisk {
    schema: String,
    entries: BTreeMap<String, DigestMemoEntry>,
}

/// Persisted `(path, size, mtime) -> blake3` memo so warm boots inspect metadata only.
#[derive(Debug, Clone)]
pub struct DigestMemo {
    path: PathBuf,
    entries: BTreeMap<String, DigestMemoEntry>,
    dirty: bool,
    memo_hits: u64,
    file_reads: u64,
}

impl DigestMemo {
    /// Loads `_runtime/cache/digest_memo.json` or returns an empty memo if absent or damaged.
    #[must_use]
    pub fn load(cache_dir: &Path) -> Self {
        let path = cache_dir.join(DIGEST_MEMO_FILE);
        let entries = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<DigestMemoDisk>(&raw).ok())
            .filter(|d| d.schema == DIGEST_MEMO_SCHEMA)
            .map(|d| d.entries)
            .unwrap_or_default();
        Self {
            path,
            entries,
            dirty: false,
            memo_hits: 0,
            file_reads: 0,
        }
    }

    /// Returns the BLAKE3 hex digest of `file`, reading only file metadata when unchanged
    /// and streaming the file on cold misses so multi-GB assets never spike heap memory.
    pub fn digest_file(&mut self, file: &Path) -> io::Result<String> {
        let (size, modified_unix_ms) = file_stat_key(file)?;
        let key = normalize_memo_path(file);
        if let Some(hit) = self.entries.get(&key) {
            if hit.size == size
                && hit.modified_unix_ms == modified_unix_ms
                && is_valid_blake3_hex(&hit.blake3)
            {
                self.memo_hits += 1;
                return Ok(hit.blake3.clone());
            }
        }
        let digest = blake3_file_hex(file)?;
        self.file_reads += 1;
        self.entries.insert(
            key,
            DigestMemoEntry {
                size,
                modified_unix_ms,
                blake3: digest.clone(),
            },
        );
        self.dirty = true;
        Ok(digest)
    }

    /// Number of digest lookups satisfied from file metadata alone in this instance.
    #[must_use]
    pub const fn memo_hits(&self) -> u64 {
        self.memo_hits
    }

    /// Number of files actually read from disk to hash in this instance.
    #[must_use]
    pub const fn file_reads(&self) -> u64 {
        self.file_reads
    }

    /// Persists the memo atomically if any entry changed.
    pub fn save_if_dirty(&mut self) -> io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        let disk = DigestMemoDisk {
            schema: DIGEST_MEMO_SCHEMA.to_owned(),
            entries: self.entries.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&disk)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        atomic_write_bytes(&self.path, &bytes)?;
        self.dirty = false;
        Ok(())
    }
}

/// Content-addressed BLAKE3 object store under `_runtime/cache/objects/`.
#[derive(Debug, Clone)]
pub struct ObjectStore {
    root: PathBuf,
}

impl ObjectStore {
    /// Creates an object store rooted at `<cache_dir>/objects`.
    #[must_use]
    pub fn new(cache_dir: &Path) -> Self {
        Self {
            root: cache_dir.join(OBJECTS_DIR_NAME),
        }
    }

    /// Returns the root `objects/` directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolves the on-disk path for a valid 64-hex BLAKE3 digest.
    #[must_use]
    pub fn object_path(&self, digest: &str) -> Option<PathBuf> {
        if !is_valid_blake3_hex(digest) {
            return None;
        }
        Some(self.root.join(&digest[..2]).join(digest))
    }

    /// Stores `bytes` under its BLAKE3 digest using temporary file + atomic rename.
    pub fn put(&self, bytes: &[u8]) -> io::Result<(String, PathBuf)> {
        let digest = blake3_hex(bytes);
        let path = self
            .object_path(&digest)
            .expect("blake3_hex always yields 64 lowercase hex digits");
        if let Ok(existing) = fs::read(&path) {
            if blake3_hex(&existing) == digest {
                return Ok((digest, path));
            }
        }
        atomic_write_bytes(&path, bytes)?;
        Ok((digest, path))
    }

    /// Reads the object for `digest` and verifies its BLAKE3 hash.
    ///
    /// If the object is corrupted (hash mismatch), it is deleted immediately and `None`
    /// is returned so the caller rebuilds it and never serves damaged bytes.
    #[must_use]
    pub fn get_verified(&self, digest: &str) -> Option<(Vec<u8>, PathBuf)> {
        let path = self.object_path(digest)?;
        let bytes = fs::read(&path).ok()?;
        if blake3_hex(&bytes) != digest {
            let _ = fs::remove_file(&path);
            return None;
        }
        Some((bytes, path))
    }

    /// Removes any object files not in `live_digests` and cleans up empty shard directories.
    #[must_use]
    pub fn prune_unreferenced(&self, live_digests: &BTreeSet<String>) -> PruneReport {
        let mut report = PruneReport::default();
        let Ok(shards) = fs::read_dir(&self.root) else {
            return report;
        };
        for shard in shards.flatten() {
            let shard_path = shard.path();
            if !shard_path.is_dir() {
                if let Ok(meta) = fs::symlink_metadata(&shard_path) {
                    if fs::remove_file(&shard_path).is_ok() {
                        report.files += 1;
                        report.bytes += meta.len();
                    }
                }
                continue;
            }
            let Ok(objs) = fs::read_dir(&shard_path) else {
                continue;
            };
            let mut remaining = 0usize;
            for obj in objs.flatten() {
                let obj_path = obj.path();
                let name = obj.file_name();
                let keep = name
                    .to_str()
                    .is_some_and(|s| is_valid_blake3_hex(s) && live_digests.contains(s));
                if keep {
                    remaining += 1;
                } else if let Ok(meta) = fs::symlink_metadata(&obj_path) {
                    if fs::remove_file(&obj_path).is_ok() {
                        report.files += 1;
                        report.bytes += meta.len();
                    }
                }
            }
            if remaining == 0 {
                let _ = fs::remove_dir(&shard_path);
            }
        }
        report
    }
}

/// One indexed entry in `_runtime/cache/index.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheEntryRecord {
    /// BLAKE3 digest of the stored object bytes in `objects/`.
    pub object_digest: String,
    /// Kind of cached artifact.
    pub kind: CachedKind,
    /// Logical target virtual path (for diagnostics).
    pub vpath: String,
    /// Boot sequence number when this entry was last used.
    pub last_used_boot: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheIndexDisk {
    schema: String,
    boot_seq: u64,
    entries: BTreeMap<String, CacheEntryRecord>,
}

/// Computes the BLAKE3 cache key from all contributing inputs.
#[must_use]
pub fn compute_cache_key(
    kind: CachedKind,
    vpath: &str,
    contributing_file_digests: &[(String, String)],
    load_order: &[String],
    fablex_version: &str,
    build_identity: &str,
) -> String {
    let mut hasher = blake3::Hasher::new();
    let kind_tag = match kind {
        CachedKind::PatchPlan => "patch_plan",
        CachedKind::AuthoredDoc => "authored_doc",
        CachedKind::PatchedGameFile => "patched_game_file",
    };
    hasher.update(b"fablex.cache-key/1\0");
    hasher.update(kind_tag.as_bytes());
    hasher.update(b"\0");
    hasher.update(vpath.as_bytes());
    hasher.update(b"\0");
    hasher.update(fablex_version.as_bytes());
    hasher.update(b"\0");
    hasher.update(build_identity.as_bytes());
    hasher.update(b"\0load_order:");
    for mod_id in load_order {
        hasher.update(mod_id.as_bytes());
        hasher.update(b"\0");
    }
    hasher.update(b"inputs:");
    for (id, digest) in contributing_file_digests {
        hasher.update(id.as_bytes());
        hasher.update(b"=");
        hasher.update(digest.as_bytes());
        hasher.update(b"\0");
    }
    hasher.finalize().to_hex().to_string()
}

/// High-level content-addressed cache combining [`ObjectStore`], [`DigestMemo`], and `index.json`.
#[derive(Debug)]
pub struct ContentCache {
    index_path: PathBuf,
    store: ObjectStore,
    memo: DigestMemo,
    boot_seq: u64,
    entries: BTreeMap<String, CacheEntryRecord>,
    dirty: bool,
}

impl ContentCache {
    /// Opens (or initializes) the content-addressed cache under `cache_dir` and starts a new boot.
    #[must_use]
    pub fn open_for_boot(cache_dir: &Path) -> Self {
        let mut cache = Self::load(cache_dir);
        cache.boot_seq = cache.boot_seq.saturating_add(1);
        cache.dirty = true;
        cache
    }

    /// Loads the cache without incrementing `boot_seq`.
    #[must_use]
    pub fn load(cache_dir: &Path) -> Self {
        let index_path = cache_dir.join(CACHE_INDEX_FILE);
        let disk = fs::read_to_string(&index_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<CacheIndexDisk>(&raw).ok())
            .filter(|d| d.schema == CACHE_INDEX_SCHEMA);
        let (boot_seq, entries) = match disk {
            Some(d) => (d.boot_seq, d.entries),
            None => (0, BTreeMap::new()),
        };
        Self {
            index_path,
            store: ObjectStore::new(cache_dir),
            memo: DigestMemo::load(cache_dir),
            boot_seq,
            entries,
            dirty: false,
        }
    }

    /// Current boot sequence number.
    #[must_use]
    pub const fn boot_seq(&self) -> u64 {
        self.boot_seq
    }

    /// Underlying content-addressed object store.
    #[must_use]
    pub fn store(&self) -> &ObjectStore {
        &self.store
    }

    /// Mutable access to the file digest memo.
    pub fn memo_mut(&mut self) -> &mut DigestMemo {
        &mut self.memo
    }

    /// Read-only access to the file digest memo.
    #[must_use]
    pub fn memo(&self) -> &DigestMemo {
        &self.memo
    }

    /// Looks up `key_digest`, verifies the stored object's BLAKE3 hash, or rebuilds and
    /// stores it via `build` when missing or corrupted.
    ///
    /// Returns `(bytes, object_path, cache_hit)`.
    pub fn get_or_build<F>(
        &mut self,
        key_digest: &str,
        vpath: &str,
        kind: CachedKind,
        build: F,
    ) -> Result<(Vec<u8>, PathBuf, bool), String>
    where
        F: FnOnce() -> Result<Vec<u8>, String>,
    {
        if let Some(rec) = self.entries.get_mut(key_digest) {
            if rec.kind == kind {
                if let Some((bytes, path)) = self.store.get_verified(&rec.object_digest) {
                    rec.last_used_boot = self.boot_seq;
                    self.dirty = true;
                    return Ok((bytes, path, true));
                }
            }
        }
        let bytes = build()?;
        let (object_digest, path) = self
            .store
            .put(&bytes)
            .map_err(|e| format!("store cache object for '{vpath}': {e}"))?;
        self.entries.insert(
            key_digest.to_owned(),
            CacheEntryRecord {
                object_digest,
                kind,
                vpath: vpath.to_owned(),
                last_used_boot: self.boot_seq,
            },
        );
        self.dirty = true;
        Ok((bytes, path, false))
    }

    /// Prunes entries unused for more than `max_unused_boots` boots (patched game files: not
    /// used by the last boot) and deletes unreferenced
    /// object files under `objects/`.
    pub fn prune_aged(&mut self, max_unused_boots: u64) -> PruneReport {
        let before = self.entries.len();
        let current = self.boot_seq;
        self.entries.retain(|_, rec| {
            let limit = match rec.kind {
                // `boot_seq` still counts the last start here, so this start removes what that
                // one did not use.
                CachedKind::PatchedGameFile => 0,
                CachedKind::PatchPlan | CachedKind::AuthoredDoc => max_unused_boots,
            };
            current.saturating_sub(rec.last_used_boot) <= limit
        });
        if self.entries.len() != before {
            self.dirty = true;
        }
        let live: BTreeSet<String> = self
            .entries
            .values()
            .map(|r| r.object_digest.clone())
            .collect();
        self.store.prune_unreferenced(&live)
    }

    /// Persists both `index.json` and `digest_memo.json` atomically.
    pub fn save(&mut self) -> io::Result<()> {
        self.memo.save_if_dirty()?;
        if !self.dirty {
            return Ok(());
        }
        let disk = CacheIndexDisk {
            schema: CACHE_INDEX_SCHEMA.to_owned(),
            boot_seq: self.boot_seq,
            entries: self.entries.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&disk)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        atomic_write_bytes(&self.index_path, &bytes)?;
        self.dirty = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warm_second_boot_reads_metadata_only_and_reuses_object() {
        let tmp = tempfile::tempdir().unwrap();
        let cache_dir = tmp.path().join("cache");
        let mod_file = tmp.path().join("mod_a.patch.json");
        fs::write(&mod_file, br#"{"target":"data/a.bxml","ops":[]}"#).unwrap();

        // Boot 1: cold miss — reads mod file and builds cached object.
        let mut c1 = ContentCache::open_for_boot(&cache_dir);
        let d1 = c1.memo_mut().digest_file(&mod_file).unwrap();
        assert_eq!(c1.memo().file_reads(), 1);
        assert_eq!(c1.memo().memo_hits(), 0);
        let key = compute_cache_key(
            CachedKind::PatchPlan,
            "data/a.bxml",
            &[("mod_a".into(), d1)],
            &["mod_a".into()],
            "0.1.0",
            "build-1",
        );
        let (bytes1, path1, hit1) = c1
            .get_or_build(&key, "data/a.bxml", CachedKind::PatchPlan, || {
                Ok(b"compiled-plan-v1".to_vec())
            })
            .unwrap();
        assert!(!hit1);
        assert_eq!(bytes1, b"compiled-plan-v1");
        assert!(path1.is_file());
        c1.save().unwrap();

        // Boot 2: warm hit — reads metadata only (0 file reads!) and hits object cache.
        let mut c2 = ContentCache::open_for_boot(&cache_dir);
        let d2 = c2.memo_mut().digest_file(&mod_file).unwrap();
        assert_eq!(c2.memo().file_reads(), 0);
        assert_eq!(c2.memo().memo_hits(), 1);
        let key2 = compute_cache_key(
            CachedKind::PatchPlan,
            "data/a.bxml",
            &[("mod_a".into(), d2)],
            &["mod_a".into()],
            "0.1.0",
            "build-1",
        );
        assert_eq!(key, key2);
        let (bytes2, path2, hit2) = c2
            .get_or_build(&key2, "data/a.bxml", CachedKind::PatchPlan, || {
                panic!("builder must not run on warm cache hit")
            })
            .unwrap();
        assert!(hit2);
        assert_eq!(bytes2, b"compiled-plan-v1");
        assert_eq!(path1, path2);
        c2.save().unwrap();
    }

    #[test]
    fn flipped_byte_in_cached_object_is_detected_and_rebuilt() {
        let tmp = tempfile::tempdir().unwrap();
        let cache_dir = tmp.path().join("cache");

        let mut c1 = ContentCache::open_for_boot(&cache_dir);
        let key = compute_cache_key(
            CachedKind::AuthoredDoc,
            "data/items.bxml",
            &[("mod_a".into(), blake3_hex(b"input"))],
            &["mod_a".into()],
            "0.1.0",
            "build-1",
        );
        let (_, obj_path, hit) = c1
            .get_or_build(&key, "data/items.bxml", CachedKind::AuthoredDoc, || {
                Ok(b"valid-bxml-bytes".to_vec())
            })
            .unwrap();
        assert!(!hit);
        c1.save().unwrap();

        // Flip one byte inside the stored object file.
        let mut raw = fs::read(&obj_path).unwrap();
        raw[0] ^= 0xFF;
        fs::write(&obj_path, &raw).unwrap();

        let mut c2 = ContentCache::open_for_boot(&cache_dir);
        let mut rebuilt = false;
        let (bytes, _, hit2) = c2
            .get_or_build(&key, "data/items.bxml", CachedKind::AuthoredDoc, || {
                rebuilt = true;
                Ok(b"valid-bxml-bytes".to_vec())
            })
            .unwrap();
        assert!(!hit2, "corrupted object must not be served as a hit");
        assert!(rebuilt, "corrupted object must be rebuilt");
        assert_eq!(bytes, b"valid-bxml-bytes");
        assert_eq!(fs::read(&obj_path).unwrap(), b"valid-bxml-bytes");
    }

    #[test]
    fn entries_unused_for_more_than_ten_boots_are_pruned() {
        let tmp = tempfile::tempdir().unwrap();
        let cache_dir = tmp.path().join("cache");

        let mut c = ContentCache::open_for_boot(&cache_dir);
        let key = compute_cache_key(
            CachedKind::PatchPlan,
            "data/old.bxml",
            &[],
            &[],
            "0.1.0",
            "build-1",
        );
        let (_, obj_path, _) = c
            .get_or_build(&key, "data/old.bxml", CachedKind::PatchPlan, || {
                Ok(b"stale-entry".to_vec())
            })
            .unwrap();
        c.save().unwrap();
        assert!(obj_path.is_file());

        // Advance 11 more boots without touching `key`.
        for _ in 0..=MAX_UNUSED_BOOTS {
            let mut next = ContentCache::open_for_boot(&cache_dir);
            let _ = next.prune_aged(MAX_UNUSED_BOOTS);
            next.save().unwrap();
        }
        assert!(
            !obj_path.exists(),
            "object unused for >10 boots must be pruned"
        );
    }

    #[test]
    fn streaming_blake3_file_hex_matches_in_memory_multi_chunk_hash() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path().join("hd_tex_mod");
        let tex_dir = mod_dir.join("new_assets").join("textures");
        fs::create_dir_all(&tex_dir).unwrap();

        // 300 KiB exercises multi-chunk streaming across all 3 callers.
        let big_bytes: Vec<u8> = (0..307_200u32)
            .map(|i| (i.wrapping_mul(17) ^ (i >> 8)) as u8)
            .collect();
        let tex_path = tex_dir.join("albedo.swatchbin");
        fs::write(&tex_path, &big_bytes).unwrap();

        let expected = blake3_hex(&big_bytes);
        assert_eq!(blake3_file_hex(&tex_path).unwrap(), expected);

        let mut cache = ContentCache::open_for_boot(&tmp.path().join("cache"));
        assert_eq!(cache.memo_mut().digest_file(&tex_path).unwrap(), expected);
        assert_eq!(
            crate::asset_breaker::digest_override_source(
                &fablex_bridge_api::OverrideSource::FilePath(tex_path)
            )
            .unwrap(),
            expected
        );

        let rel = "new_assets/textures/albedo.swatchbin";
        let mut ref_hasher = blake3::Hasher::new();
        ref_hasher.update(rel.as_bytes());
        ref_hasher.update(&[0u8]);
        ref_hasher.update(&(big_bytes.len() as u64).to_le_bytes());
        ref_hasher.update(&big_bytes);
        let expected_dir = format!("blake3:{}", ref_hasher.finalize().to_hex());
        assert_eq!(
            crate::flight_recorder::digest_mod_dir(&mod_dir).unwrap(),
            expected_dir
        );
    }
}
