//! Clears `_runtime/cache/` at the start of each boot.
//!
//! Everything in the cache is rebuilt during Stage 0 (patched data files, the cache index)
//! or while mods run (spilled VFS payloads in `vfs_mem/`), so what a previous session left
//! is stale: files of mods since removed, payloads a crash never cleaned up. Without this
//! the folder only grows. The build identity cache is kept: it saves hashing the game
//! executable on every start.

use std::fs;
use std::path::Path;

/// Entries kept across boots (`build_identity.json`, the content-addressed BLAKE3 cache managed
/// by [`crate::content_cache`], and the list of files in the game's archives).
pub const KEEP: [&str; 5] = [
    "build_identity.json",
    crate::content_cache::OBJECTS_DIR_NAME,
    crate::content_cache::CACHE_INDEX_FILE,
    crate::content_cache::DIGEST_MEMO_FILE,
    fablex_bxml::game_files::ARCHIVE_INDEX_FILE,
];

/// What [`prune_runtime_cache`] removed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PruneReport {
    /// Files and links removed (folders count their files).
    pub files: u64,
    /// Bytes those files held.
    pub bytes: u64,
}

/// Removes everything under `cache_dir` except [`KEEP`]. Links and junctions are removed
/// themselves, never followed. Errors (a file another program holds open) are skipped.
#[must_use]
pub fn prune_runtime_cache(cache_dir: &Path) -> PruneReport {
    let mut report = PruneReport::default();
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return report;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if KEEP.iter().any(|k| name.eq_ignore_ascii_case(k)) {
            continue;
        }
        remove_entry(&entry.path(), &mut report);
    }
    report
}

/// Removes ephemeral loose files (`vfs_mem/`, legacy cache files) AND prunes content-addressed
/// objects under `objects/` that have been unused for more than `max_unused_boots` boots (`F-70`).
#[must_use]
pub fn prune_runtime_cache_by_age(cache_dir: &Path, max_unused_boots: u64) -> PruneReport {
    let mut report = prune_runtime_cache(cache_dir);
    let mut cache = crate::content_cache::ContentCache::load(cache_dir);
    if cache.boot_seq() > 0 {
        let aged = cache.prune_aged(max_unused_boots);
        report.files += aged.files;
        report.bytes += aged.bytes;
        let _ = cache.save();
    }
    report
}

fn remove_entry(path: &Path, report: &mut PruneReport) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    let ft = meta.file_type();
    if ft.is_symlink() {
        // A directory link on Windows is removed with remove_dir.
        if fs::remove_file(path).is_ok() || fs::remove_dir(path).is_ok() {
            report.files += 1;
        }
    } else if ft.is_dir() {
        if let Ok(children) = fs::read_dir(path) {
            for child in children.flatten() {
                remove_entry(&child.path(), report);
            }
        }
        let _ = fs::remove_dir(path);
    } else if fs::remove_file(path).is_ok() {
        report.files += 1;
        report.bytes += meta.len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clears_stale_files_and_keeps_the_identity_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("cache");
        fs::create_dir_all(cache.join("Media/Data")).unwrap();
        fs::create_dir_all(cache.join("vfs_mem")).unwrap();
        fs::write(cache.join("Media/Data/Old.bxml"), vec![0u8; 1000]).unwrap();
        fs::write(cache.join("vfs_mem/vfs_7_x.dds"), vec![0u8; 24]).unwrap();
        fs::write(cache.join("cache_index.json"), b"{}").unwrap();
        fs::write(cache.join("build_identity.json"), b"{\"keep\":1}").unwrap();

        let r = prune_runtime_cache(&cache);
        assert_eq!(r.files, 3);
        assert_eq!(r.bytes, 1000 + 24 + 2);
        let left: Vec<_> = fs::read_dir(&cache)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(left, vec!["build_identity.json".to_owned()]);
        assert_eq!(
            prune_runtime_cache(&tmp.path().join("missing")),
            PruneReport::default()
        );
    }

    #[cfg(unix)]
    #[test]
    fn never_follows_links_out_of_the_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep.txt"), b"mine").unwrap();
        let cache = tmp.path().join("cache");
        fs::create_dir_all(&cache).unwrap();
        std::os::unix::fs::symlink(&outside, cache.join("link")).unwrap();

        let r = prune_runtime_cache(&cache);
        assert_eq!(r.files, 1);
        assert!(outside.join("keep.txt").is_file());
        assert!(!cache.join("link").exists());
    }
}
