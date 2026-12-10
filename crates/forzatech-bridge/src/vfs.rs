//! USVFS-safe virtual filesystem override registry with `TL_IN_HOOK` re-entrancy protection.
//!
//! Only `CreateFileW` (and optional DirectStorage hooks) are intercepted; lower-level
//! `ntdll` file syscalls are deliberately left untouched so MO2 USVFS works cleanly.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use arc_swap::ArcSwap;
use fablex_bridge_api::{BridgeError, BridgeResult, OverrideHandle, OverrideSource, VPath};

thread_local! {
    /// Per-thread re-entrancy guard protecting `CreateFileW` / DirectStorage hook paths
    /// against infinite recursion or deadlock inside USVFS-virtualized workspaces.
    pub static TL_IN_HOOK: Cell<bool> = const { Cell::new(false) };
}

/// RAII scope guard that clears [`TL_IN_HOOK`] automatically when dropped.
#[derive(Debug)]
pub struct InHookGuard {
    _private: (),
}

impl InHookGuard {
    /// Attempts to enter the VFS hook scope on the current thread.
    ///
    /// Returns `None` if [`TL_IN_HOOK`] is already `true` (re-entrant call).
    #[must_use]
    pub fn try_enter() -> Option<Self> {
        let entered = TL_IN_HOOK.with(|flag| {
            if flag.get() {
                false
            } else {
                flag.set(true);
                true
            }
        });
        entered.then_some(Self { _private: () })
    }
}

impl Drop for InHookGuard {
    fn drop(&mut self) {
        TL_IN_HOOK.with(|flag| flag.set(false));
    }
}

/// Returns `true` if the current thread is currently executing inside a VFS hook detour.
#[must_use]
pub fn tl_in_hook_active() -> bool {
    TL_IN_HOOK.with(Cell::get)
}

/// Normalized virtual asset entry tracked inside [`VfsOverrideTable`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VfsMountedEntry {
    /// Handle identifying this mount layer.
    pub handle: OverrideHandle,
    /// Original normalized [`VPath`] (`data/...`).
    pub vpath: VPath,
    /// Lowercase Windows-separator key (`data\...`).
    pub match_key: String,
    /// Resolved backing disk path (materialized into cache for in-memory payloads).
    pub disk_path: PathBuf,
}

/// Lock-free `ArcSwap`-backed VFS override table queried from `CreateFileW`.
#[derive(Debug)]
pub struct VfsOverrideTable {
    entries: ArcSwap<BTreeMap<String, Vec<VfsMountedEntry>>>,
    by_handle: Mutex<BTreeMap<OverrideHandle, String>>,
    next_id: AtomicU64,
    cache_dir: Mutex<Option<PathBuf>>,
}

impl Default for VfsOverrideTable {
    fn default() -> Self {
        Self::new(None)
    }
}

impl VfsOverrideTable {
    /// Creates an empty VFS override table with an optional cache directory for byte payloads.
    #[must_use]
    pub fn new(cache_dir: Option<PathBuf>) -> Self {
        Self {
            entries: ArcSwap::from_pointee(BTreeMap::new()),
            by_handle: Mutex::new(BTreeMap::new()),
            next_id: AtomicU64::new(1),
            cache_dir: Mutex::new(cache_dir),
        }
    }

    /// Updates the cache directory used to materialize in-memory byte overrides for `CreateFileW`.
    pub fn set_cache_dir(&self, cache_dir: Option<PathBuf>) {
        *self.cache_dir.lock().unwrap_or_else(|e| e.into_inner()) = cache_dir;
    }

    /// Mounts a virtual override, returning an [`OverrideHandle`].
    pub fn mount(&self, vpath: &VPath, source: &OverrideSource) -> BridgeResult<OverrideHandle> {
        let key = normalize_vpath_key(vpath.as_str());
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let handle = OverrideHandle(id);
        let disk_path = match source {
            OverrideSource::FilePath(p) => p.clone(),
            OverrideSource::InMemory(bytes) => self.materialize_bytes_override(id, &key, bytes)?,
        };

        let mut handles_guard = self.by_handle.lock().unwrap_or_else(|e| e.into_inner());
        let current = self.entries.load();
        let mut next = (**current).clone();
        next.entry(key.clone()).or_default().push(VfsMountedEntry {
            handle,
            vpath: vpath.clone(),
            match_key: key.clone(),
            disk_path,
        });
        self.entries.store(Arc::new(next));
        handles_guard.insert(handle, key);
        Ok(handle)
    }

    /// Unmounts a previously registered virtual override handle.
    pub fn unmount(&self, handle: OverrideHandle) -> BridgeResult<()> {
        let mut handles_guard = self.by_handle.lock().unwrap_or_else(|e| e.into_inner());
        let Some(key) = handles_guard.remove(&handle) else {
            return Err(BridgeError::UnknownHandle {
                kind: "OverrideHandle",
                handle: handle.raw(),
            });
        };
        let current = self.entries.load();
        let mut next = (**current).clone();
        if let Some(stack) = next.get_mut(&key) {
            stack.retain(|entry| entry.handle != handle);
            if stack.is_empty() {
                next.remove(&key);
            }
        }
        self.entries.store(Arc::new(next));
        Ok(())
    }

    /// Resolves a raw Windows or POSIX path against mounted VFS overrides.
    #[must_use]
    pub fn resolve_open_path(&self, raw_path: &str) -> Option<PathBuf> {
        let norm = normalize_os_path_for_lookup(raw_path);
        let map = self.entries.load();
        if map.is_empty() {
            return None;
        }
        if let Some(top) = map.get(&norm).and_then(|s| s.last()) {
            return Some(top.disk_path.clone());
        }
        // Match normalized virtual suffix (`...\data\foo\bar.bxml` -> `data\foo\bar.bxml`)
        let mut best: Option<(&str, &VfsMountedEntry)> = None;
        for (key, stack) in map.iter() {
            let Some(top) = stack.last() else {
                continue;
            };
            if norm.ends_with(key.as_str()) {
                let prefix_ok =
                    norm.len() == key.len() || norm.as_bytes()[norm.len() - key.len() - 1] == b'\\';
                if prefix_ok && best.is_none_or(|(bkey, _)| key.len() > bkey.len()) {
                    best = Some((key.as_str(), top));
                }
            }
        }
        best.map(|(_, entry)| entry.disk_path.clone())
    }

    /// Returns the number of distinct normalized virtual paths currently mounted.
    #[must_use]
    pub fn mounted_vpath_count(&self) -> usize {
        self.entries.load().len()
    }

    fn materialize_bytes_override(
        &self,
        id: u64,
        key: &str,
        bytes: &[u8],
    ) -> BridgeResult<PathBuf> {
        let base_dir = self
            .cache_dir
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("fablex_vfs_cache"));
        fs::create_dir_all(&base_dir).map_err(|e| BridgeError::MountFailed {
            vpath: key.to_string(),
            reason: format!("failed creating VFS cache dir {}: {e}", base_dir.display()),
        })?;
        let key_posix = key.replace('\\', "/");
        let leaf = Path::new(&key_posix)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("override.bin");
        let out_path = base_dir.join(format!("vfs_{id}_{leaf}"));
        fs::write(&out_path, bytes).map_err(|e| BridgeError::MountFailed {
            vpath: key.to_string(),
            reason: format!(
                "failed writing cached VFS payload {}: {e}",
                out_path.display()
            ),
        })?;
        Ok(out_path)
    }
}

/// Normalizes a [`VPath`] into lowercase Windows-backslash form for fast hook matching.
#[must_use]
pub fn normalize_vpath_key(vpath: &str) -> String {
    vpath
        .trim()
        .trim_start_matches(['/', '\\'])
        .replace('/', "\\")
        .to_ascii_lowercase()
}

/// Normalizes an OS path passed to `CreateFileW` into lowercase Windows-backslash form.
#[must_use]
pub fn normalize_os_path_for_lookup(raw: &str) -> String {
    let stripped = raw
        .trim()
        .strip_prefix(r"\\?\")
        .or_else(|| raw.trim().strip_prefix(r"\??\"))
        .unwrap_or(raw.trim());
    stripped.replace('/', "\\").to_ascii_lowercase()
}

/// Validates or round-trips a ForzaTech `.bxml` binary payload via `forzatech-formats`.
pub fn validate_bxml_payload(bytes: &[u8]) -> BridgeResult<usize> {
    let doc = forzatech_formats::bxml::BxmlDocument::from_bytes(bytes).map_err(|err| {
        BridgeError::InvalidArgument {
            param: "bxml",
            reason: err.to_string(),
        }
    })?;
    Ok(doc.root.tag.len())
}
