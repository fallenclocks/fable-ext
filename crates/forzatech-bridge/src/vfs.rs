//! USVFS-safe virtual filesystem override registry with `TL_IN_HOOK` re-entrancy protection.
//!
//! Only `CreateFileW` (and optional DirectStorage hooks) are intercepted; lower-level
//! `ntdll` file syscalls are deliberately left untouched so MO2 USVFS works cleanly.
//!
//! # Hook-path cost
//!
//! Every mount or unmount rebuilds a [`RedirectIndex`] off the hot path and swaps it in
//! atomically. A hook then calls [`VfsOverrideTable::resolve_wide`] with the caller's raw
//! UTF-16 path: one right-to-left pass hashes each path suffix, candidates are confirmed by a
//! case-folded compare, and the result carries a pre-encoded, NUL-terminated wide path ready
//! to pass to the original function. That path does not allocate.
//!
//! Each redirect bumps a per-path hit counter ([`VfsOverrideTable::hit_count`]), which the
//! engine contract suite uses to prove a replacement was actually served by the game.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use arc_swap::ArcSwap;
use fablex_bridge_api::{
    BridgeError, BridgeResult, OverrideHandle, OverrideSource, SpillPolicy, VPath,
};

use crate::game_folder::GameFolders;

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
        // Built only when entered: dropping a second guard would clear the outer one's flag.
        entered.then(|| Self { _private: () })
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

/// One redirect target precomputed for the hook path.
#[derive(Debug)]
pub struct RedirectTarget {
    /// Normalized match key (`data\world\weather.bxml`), as UTF-16.
    key_wide: Box<[u16]>,
    /// Backing disk path, NUL-terminated UTF-16, ready for `CreateFileW`.
    disk_path_wide: Box<[u16]>,
    /// Backing disk path.
    disk_path: PathBuf,
    /// Backing files of every layer mounted at this key, as UTF-16. Opening one of these is
    /// FableExt or a mod reading a mod's own file, not the game asking for the original.
    own_files: Box<[Box<[u16]>]>,
    /// Shared per-key hit counter (survives remounts of the same key).
    hits: Arc<AtomicU64>,
    /// Load-order index of the owning mod (or [`fablex_bridge_api::breadcrumbs::MOD_CORE`]).
    mod_ix: u16,
    /// Interned breadcrumb site ID for this virtual path (or `0` if none installed).
    site_id: u32,
}

impl RedirectTarget {
    /// NUL-terminated UTF-16 disk path to hand to the original file-open function.
    #[must_use]
    pub fn disk_path_wide(&self) -> &[u16] {
        &self.disk_path_wide
    }

    /// Backing disk path.
    #[must_use]
    pub fn disk_path(&self) -> &Path {
        &self.disk_path
    }

    /// Whether `path` (no long-path prefix) is one of the mounted files themselves.
    fn is_own_file(&self, path: &[u16]) -> bool {
        self.own_files.iter().any(|own| {
            let own = strip_long_path_prefix(own);
            own.len() == path.len()
                && own
                    .iter()
                    .zip(path)
                    .all(|(&a, &b)| fold_unit(a) == fold_unit(b))
        })
    }
}

/// Immutable lookup index built from the mounted table, keyed by a case-folded suffix hash.
#[derive(Debug, Default)]
pub struct RedirectIndex {
    by_hash: HashMap<u64, Vec<RedirectTarget>>,
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Folds one UTF-16 unit for matching: ASCII lowercase and `/` to `\`.
#[inline]
pub(crate) fn fold_unit(c: u16) -> u16 {
    match c {
        0x2F => 0x5C,
        0x41..=0x5A => c + 0x20,
        _ => c,
    }
}

#[inline]
pub(crate) fn is_separator(c: u16) -> bool {
    c == 0x5C || c == 0x2F
}

/// Right-to-left FNV-1a over folded units, so every suffix hash falls out of one pass.
#[inline]
fn hash_step(h: u64, c: u16) -> u64 {
    let c = fold_unit(c);
    let h = (h ^ u64::from(c & 0xFF)).wrapping_mul(FNV_PRIME);
    (h ^ u64::from(c >> 8)).wrapping_mul(FNV_PRIME)
}

fn hash_key(key: &[u16]) -> u64 {
    key.iter().rev().fold(FNV_OFFSET, |h, &c| hash_step(h, c))
}

pub(crate) fn strip_long_path_prefix(path: &[u16]) -> &[u16] {
    // `\\?\` and `\??\` are both four units.
    const LONG: [u16; 4] = [0x5C, 0x5C, 0x3F, 0x5C];
    const NT: [u16; 4] = [0x5C, 0x3F, 0x3F, 0x5C];
    if path.starts_with(&LONG) || path.starts_with(&NT) {
        &path[4..]
    } else {
        path
    }
}

pub(crate) fn trim_wide(mut path: &[u16]) -> &[u16] {
    while let [first, rest @ ..] = path {
        if *first == 0x20 || *first == 0x09 {
            path = rest;
        } else {
            break;
        }
    }
    while let [rest @ .., last] = path {
        if *last == 0x20 || *last == 0x09 {
            path = rest;
        } else {
            break;
        }
    }
    path
}

pub(crate) fn path_to_wide(path: &Path) -> Vec<u16> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str().encode_wide().collect()
    }
    #[cfg(not(windows))]
    {
        path.to_string_lossy().encode_utf16().collect()
    }
}

fn path_to_wide_nul(path: &Path) -> Box<[u16]> {
    let mut wide = path_to_wide(path);
    wide.push(0);
    wide.into_boxed_slice()
}

impl RedirectIndex {
    fn build(
        entries: &BTreeMap<String, Vec<VfsMountedEntry>>,
        counters: &Mutex<BTreeMap<String, Arc<AtomicU64>>>,
    ) -> Self {
        let mut counters = counters.lock().unwrap_or_else(|e| e.into_inner());
        let mut by_hash: HashMap<u64, Vec<RedirectTarget>> = HashMap::new();
        for (key, stack) in entries {
            let Some(top) = stack.last() else {
                continue;
            };
            let key_wide: Box<[u16]> = key.encode_utf16().collect();
            let hits = counters
                .entry(key.clone())
                .or_insert_with(|| Arc::new(AtomicU64::new(0)))
                .clone();
            let mod_ix = fablex_bridge_api::breadcrumbs::mod_index_for_path(&top.disk_path);
            let site_id = fablex_bridge_api::breadcrumbs::intern_site(key);
            by_hash
                .entry(hash_key(&key_wide))
                .or_default()
                .push(RedirectTarget {
                    key_wide,
                    disk_path_wide: path_to_wide_nul(&top.disk_path),
                    disk_path: top.disk_path.clone(),
                    own_files: stack
                        .iter()
                        .map(|entry| {
                            let wide = path_to_wide_nul(&entry.disk_path);
                            wide[..wide.len() - 1].into()
                        })
                        .collect(),
                    hits,
                    mod_ix,
                    site_id,
                });
        }
        Self { by_hash }
    }

    /// Finds the longest mounted key that equals `path` or one of its `\`-separated suffixes.
    ///
    /// Returns `None` when `path` is a mounted file itself: `<mod>/assets/Data/x` also ends
    /// in the key `data\x`, and such an open must neither count as the game's nor be sent to
    /// another mod's file.
    fn resolve(&self, raw: &[u16]) -> Option<&RedirectTarget> {
        if self.by_hash.is_empty() {
            return None;
        }
        let path = strip_long_path_prefix(trim_wide(raw));
        let mut h = FNV_OFFSET;
        let mut best: Option<&RedirectTarget> = None;
        for i in (0..path.len()).rev() {
            h = hash_step(h, path[i]);
            let at_boundary = i == 0 || is_separator(path[i - 1]);
            if !at_boundary {
                continue;
            }
            let suffix = &path[i..];
            if let Some(candidates) = self.by_hash.get(&h) {
                if let Some(t) = candidates.iter().find(|t| {
                    t.key_wide.len() == suffix.len()
                        && t.key_wide
                            .iter()
                            .zip(suffix)
                            .all(|(&k, &c)| k == fold_unit(c))
                }) {
                    // Walking right to left, each later hit is a longer suffix.
                    best = Some(t);
                }
            }
        }
        best.filter(|target| !target.is_own_file(path))
    }
}

/// Lock-free `ArcSwap`-backed VFS override table queried from `CreateFileW`.
#[derive(Debug)]
pub struct VfsOverrideTable {
    entries: ArcSwap<BTreeMap<String, Vec<VfsMountedEntry>>>,
    index: ArcSwap<RedirectIndex>,
    counters: Mutex<BTreeMap<String, Arc<AtomicU64>>>,
    by_handle: Mutex<BTreeMap<OverrideHandle, String>>,
    next_id: AtomicU64,
    cache_dir: Mutex<Option<PathBuf>>,
    game_folders: GameFolders,
}

/// Why an open was not sent to a mod's file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotRedirected {
    /// No mod replaces this path.
    NoMatch,
    /// A mod replaces it, but the open could change the file.
    Write,
    /// The end of the path matches a mod's file, but it lies outside the game's folder.
    OutsideGameFolder,
}

impl NotRedirected {
    /// The reason for the recon log, or `None` when no mod file was involved.
    #[must_use]
    pub const fn recon_note(self) -> Option<&'static str> {
        match self {
            Self::NoMatch => None,
            Self::Write => Some("not redirected, the game opens it for writing:"),
            Self::OutsideGameFolder => Some("not redirected, it is outside the game folder:"),
        }
    }
}

/// Whose file a path names. See [`VfsOverrideTable::owner_of`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathOwner {
    /// In the game folder, where a mod can replace it. `replaced_by_mod` says that one does.
    Game { replaced_by_mod: bool },
    /// In `FableExtMods`.
    FableExt,
    /// Outside the game folder.
    Other,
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
            index: ArcSwap::from_pointee(RedirectIndex::default()),
            counters: Mutex::new(BTreeMap::new()),
            by_handle: Mutex::new(BTreeMap::new()),
            next_id: AtomicU64::new(1),
            cache_dir: Mutex::new(cache_dir),
            game_folders: GameFolders::default(),
        }
    }

    /// Redirects only opens of files inside `folders`.
    #[must_use]
    pub fn within(mut self, folders: GameFolders) -> Self {
        self.game_folders = folders;
        self
    }

    /// Updates the cache directory used to materialize in-memory byte overrides for `CreateFileW`.
    pub fn set_cache_dir(&self, cache_dir: Option<PathBuf>) {
        *self.cache_dir.lock().unwrap_or_else(|e| e.into_inner()) = cache_dir;
    }

    /// Mounts a virtual override, returning an [`OverrideHandle`].
    ///
    /// Each call rebuilds the redirect index, so mounting many files one at a time costs
    /// time proportional to the square of the file count. Boot code should use
    /// [`Self::mount_many`], which rebuilds the index once for the whole batch.
    pub fn mount(&self, vpath: &VPath, source: &OverrideSource) -> BridgeResult<OverrideHandle> {
        let mut handles = self.mount_many(std::iter::once((vpath, source)))?;
        Ok(handles.remove(0))
    }

    /// Mounts every `(vpath, source)` pair as one batch and returns their handles in order.
    ///
    /// All payloads are materialized first, then the table and the redirect index are
    /// rebuilt and published once, so the cost grows linearly with the total mount count.
    /// The batch is all or nothing: if any in-memory payload cannot be written, nothing is
    /// published. Later entries for the same path stack above earlier ones (last wins).
    pub fn mount_many<'a, I>(&self, mounts: I) -> BridgeResult<Vec<OverrideHandle>>
    where
        I: IntoIterator<Item = (&'a VPath, &'a OverrideSource)>,
    {
        let mut staged = Vec::new();
        let mut written: Vec<PathBuf> = Vec::new();
        for (vpath, source) in mounts {
            let key = normalize_vpath_key(vpath.as_str());
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let handle = OverrideHandle(id);
            let disk_path = match source {
                OverrideSource::FilePath(p) => p.clone(),
                OverrideSource::InMemory { bytes, spill } => {
                    if matches!(spill, SpillPolicy::Never) {
                        for path in &written {
                            let _ = fs::remove_file(path);
                        }
                        return Err(BridgeError::MountFailed {
                            vpath: key,
                            reason: "in-memory override carries SpillPolicy::Never and cannot be spilled to disk by the loose-file VFS layer; requires the in-memory engine mount layer".to_owned(),
                        });
                    }
                    match self.materialize_bytes_override(id, &key, bytes) {
                        Ok(path) => {
                            written.push(path.clone());
                            path
                        }
                        Err(err) => {
                            for path in &written {
                                let _ = fs::remove_file(path);
                            }
                            return Err(err);
                        }
                    }
                }
            };
            staged.push(VfsMountedEntry {
                handle,
                vpath: vpath.clone(),
                match_key: key,
                disk_path,
            });
        }
        if staged.is_empty() {
            return Ok(Vec::new());
        }

        let mut handles_guard = self.by_handle.lock().unwrap_or_else(|e| e.into_inner());
        let current = self.entries.load();
        let mut next = (**current).clone();
        let mut handles = Vec::with_capacity(staged.len());
        for entry in staged {
            handles.push(entry.handle);
            handles_guard.insert(entry.handle, entry.match_key.clone());
            next.entry(entry.match_key.clone()).or_default().push(entry);
        }
        self.publish(next);
        Ok(handles)
    }

    /// Unmounts a previously registered virtual override handle.
    pub fn unmount(&self, handle: OverrideHandle) -> BridgeResult<()> {
        self.unmount_many(&[handle])
    }

    /// Unmounts every handle in `handles` and republishes the index once.
    ///
    /// Unknown handles are reported as an error after every known handle has been removed,
    /// so a partial rollback still cleans up as much as it can.
    pub fn unmount_many(&self, handles: &[OverrideHandle]) -> BridgeResult<()> {
        if handles.is_empty() {
            return Ok(());
        }
        let mut handles_guard = self.by_handle.lock().unwrap_or_else(|e| e.into_inner());
        let current = self.entries.load();
        let mut next = (**current).clone();
        let mut unknown = None;
        let mut removed_any = false;
        for &handle in handles {
            let Some(key) = handles_guard.remove(&handle) else {
                unknown.get_or_insert(handle);
                continue;
            };
            removed_any = true;
            if let Some(stack) = next.get_mut(&key) {
                stack.retain(|entry| entry.handle != handle);
                if stack.is_empty() {
                    next.remove(&key);
                }
            }
        }
        if removed_any {
            self.publish(next);
        }
        match unknown {
            Some(handle) => Err(BridgeError::UnknownHandle {
                kind: "OverrideHandle",
                handle: handle.raw(),
            }),
            None => Ok(()),
        }
    }

    fn publish(&self, next: BTreeMap<String, Vec<VfsMountedEntry>>) {
        // Build the hook index before publishing so readers never see a half-built table.
        let index = RedirectIndex::build(&next, &self.counters);
        self.entries.store(Arc::new(next));
        self.index.store(Arc::new(index));
    }

    /// Resolves a raw UTF-16 path that is opened for reading. See [`Self::resolve_open`].
    pub fn resolve_wide<R>(&self, raw: &[u16], f: impl FnOnce(&RedirectTarget) -> R) -> Option<R> {
        self.resolve_open(raw, false, f).ok()
    }

    /// Resolves a raw UTF-16 path from a file-open hook. It allocates only when a mod's file
    /// matches a relative path or one with `.`, `..` or doubled separators.
    ///
    /// Matches the longest mounted key equal to the path or to one of its `\`-separated
    /// suffixes (case-insensitive for ASCII, `/` and `\` interchangeable, `\\?\` stripped),
    /// bumps that key's hit counter, and calls `f` with the target. The target borrows the
    /// current index, so use it (for example, call the original `CreateFileW`) inside `f`.
    ///
    /// An open that `may_change` the file ([`crate::game_folder::may_change_file`]) and an open
    /// outside the game's folder go to the original path.
    pub fn resolve_open<R>(
        &self,
        raw: &[u16],
        may_change: bool,
        f: impl FnOnce(&RedirectTarget) -> R,
    ) -> Result<R, NotRedirected> {
        let index = self.index.load();
        let target = index.resolve(raw).ok_or(NotRedirected::NoMatch)?;
        if !self.game_folders.contains(raw) {
            return Err(NotRedirected::OutsideGameFolder);
        }
        if may_change {
            return Err(NotRedirected::Write);
        }
        target.hits.fetch_add(1, Ordering::Relaxed);
        fablex_bridge_api::breadcrumbs::record_point(
            fablex_bridge_api::breadcrumbs::Boundary::VfsServe,
            fablex_bridge_api::breadcrumbs::Mark {
                mod_ix: target.mod_ix,
                site: target.site_id,
                frame: fablex_bridge_api::breadcrumbs::current_frame(),
                t_us: fablex_bridge_api::breadcrumbs::now_us(),
                arg: 0,
            },
        );
        Ok(f(target))
    }

    /// Whose file `raw` names, for calls that are not redirected. Counts no hit.
    #[must_use]
    pub fn owner_of(&self, raw: &[u16]) -> PathOwner {
        if self.game_folders.is_in_mods_folder(raw) {
            PathOwner::FableExt
        } else if self.game_folders.contains(raw) {
            let replaced_by_mod = self.index.load().resolve(raw).is_some();
            PathOwner::Game { replaced_by_mod }
        } else {
            PathOwner::Other
        }
    }

    /// Resolves a raw Windows or POSIX path against mounted VFS overrides.
    ///
    /// Convenience wrapper over [`VfsOverrideTable::resolve_wide`] for tests and tools; it
    /// allocates, so hooks should call `resolve_wide` directly.
    #[must_use]
    pub fn resolve_open_path(&self, raw_path: &str) -> Option<PathBuf> {
        let wide: Vec<u16> = raw_path.encode_utf16().collect();
        self.resolve_wide(&wide, |t| t.disk_path.clone())
    }

    /// How many times the game opened `vpath` and was redirected to an override.
    ///
    /// Counts persist across unmount and remount of the same path, so a test can mount,
    /// trigger a load and read back a non-zero count.
    #[must_use]
    pub fn hit_count(&self, vpath: &VPath) -> u64 {
        let key = normalize_vpath_key(vpath.as_str());
        self.counters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .map_or(0, |c| c.load(Ordering::Relaxed))
    }

    /// Snapshot of every redirect hit counter, keyed by normalized match key.
    #[must_use]
    pub fn hit_counts(&self) -> BTreeMap<String, u64> {
        self.counters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(k, c)| (k.clone(), c.load(Ordering::Relaxed)))
            .collect()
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
            .unwrap_or_else(|| {
                std::env::temp_dir().join(format!("fablex_vfs_cache_{}", std::process::id()))
            });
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

/// Validates or round-trips a ForzaTech `.bxml` binary payload via `fablex-formats`.
pub fn validate_bxml_payload(bytes: &[u8]) -> BridgeResult<usize> {
    let doc = fablex_formats::bxml::BxmlDocument::from_bytes(bytes).map_err(|err| {
        BridgeError::InvalidArgument {
            param: "bxml",
            reason: err.to_string(),
        }
    })?;
    Ok(doc.root.tag.len())
}

/// Outcome of mount-time ForzaTech asset header validation under `[vfs] strict_format_check`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssetValidation {
    /// Header matches a supported ForzaTech container version cleanly.
    Valid,
    /// Recognized container or encrypted `.slt` whose inner version/encryption is unverified
    /// pre-launch; allowed with an `FX-W431` warning when `strict_format_check = false`.
    Warn(String),
}

/// Validates that `bytes` match the ForzaTech container magic claimed by `vpath`'s extension,
/// honoring `[vfs] strict_format_check`.
///
/// Clear cross-format mismatches (for example arbitrary garbage or a PNG renamed `.bxml`) are
/// always refused (`Err`), while recognized ForzaTech containers with a newer container version
/// byte (e.g. `BXML` v3+) or TFIT-encrypted `.slt` databases return [`AssetValidation::Warn`]
/// when `strict_format_check = false` and `Err` when `strict_format_check = true`.
pub fn validate_asset_magic_with_policy(
    vpath: &str,
    bytes: &[u8],
    strict_format_check: bool,
) -> Result<AssetValidation, String> {
    use fablex_formats::bxml::{BXML_MAGIC, BXML_MAX_VERSION};
    use fablex_formats::{detect_format, AssetFormat};

    let Some(ext) = vpath.rsplit('.').next().filter(|_| vpath.contains('.')) else {
        return Ok(AssetValidation::Valid);
    };
    let ext_lower = ext.to_ascii_lowercase();
    let (expected, detected) = match ext_lower.as_str() {
        "bxml" => (AssetFormat::Bxml, detect_format(bytes, None)),
        "str" => (AssetFormat::StrTable, detect_format(bytes, None)),
        "slt" => (AssetFormat::SltSqlite, detect_format(bytes, Some(vpath))),
        "minizip" => (AssetFormat::MiniZip, detect_format(bytes, None)),
        "zip" => (AssetFormat::ZipArchive, detect_format(bytes, Some(vpath))),
        "modelbin" => (AssetFormat::ModelBin, detect_format(bytes, Some(vpath))),
        "swatchbin" => (AssetFormat::SwatchBin, detect_format(bytes, Some(vpath))),
        "materialbin" => (AssetFormat::MaterialBin, detect_format(bytes, Some(vpath))),
        "shaderbin" => (AssetFormat::ShaderBin, detect_format(bytes, Some(vpath))),
        "pb" => {
            if bytes.len() < 16 {
                return Err(format!(
                    "asset '{vpath}' is too short ({} bytes) for a ForzaTech .pb swatchbin",
                    bytes.len()
                ));
            }
            (AssetFormat::SwatchBin, detect_format(bytes, Some(vpath)))
        }
        _ => return Ok(AssetValidation::Valid),
    };

    if ext_lower == "slt" && detected == AssetFormat::SltEncryptedTfit {
        if bytes.len() < 16 {
            return Err(format!(
                "asset '{vpath}' is too short ({} bytes) for a ForzaTech .slt database",
                bytes.len()
            ));
        }
        let msg = format!(
            "asset '{vpath}' is a non-SQLite / TFIT-encrypted .slt container (pre-launch decoder unverified)"
        );
        return if strict_format_check {
            Err(msg)
        } else {
            Ok(AssetValidation::Warn(msg))
        };
    }

    if detected != expected {
        return Err(format!(
            "asset '{vpath}' claims '.{ext_lower}' ({expected:?}) but content detected as {detected:?}"
        ));
    }

    if ext_lower == "bxml" && bytes.len() >= 5 && bytes[..4] == BXML_MAGIC {
        let ver = bytes[4];
        if ver > BXML_MAX_VERSION {
            let msg = format!(
                "asset '{vpath}' carries BXML container version {ver} (pre-launch codec verified up to v{BXML_MAX_VERSION})"
            );
            return if strict_format_check {
                Err(msg)
            } else {
                Ok(AssetValidation::Warn(msg))
            };
        }
    }

    Ok(AssetValidation::Valid)
}

/// Validates that `bytes` match the ForzaTech container magic claimed by `vpath`'s extension
/// (`F-72` asset breaker mount-time check) using the default non-strict container policy.
pub fn validate_asset_magic(vpath: &str, bytes: &[u8]) -> Result<(), String> {
    validate_asset_magic_with_policy(vpath, bytes, false).map(|_| ())
}

/// Reads the header prefix of `disk_path` (up to 4 KiB) and runs [`validate_asset_magic_with_policy`].
pub fn validate_asset_file_format_with_policy(
    vpath: &str,
    disk_path: &Path,
    strict_format_check: bool,
) -> Result<AssetValidation, String> {
    use std::io::Read;
    let mut file = fs::File::open(disk_path)
        .map_err(|e| format!("unable to open asset '{}': {e}", disk_path.display()))?;
    let mut buf = vec![0u8; 4096];
    let n = file
        .read(&mut buf)
        .map_err(|e| format!("unable to read asset '{}': {e}", disk_path.display()))?;
    buf.truncate(n);
    validate_asset_magic_with_policy(vpath, &buf, strict_format_check)
}

/// Reads the header prefix of `disk_path` (up to 4 KiB) and runs [`validate_asset_magic`].
pub fn validate_asset_file_format(vpath: &str, disk_path: &Path) -> Result<(), String> {
    validate_asset_file_format_with_policy(vpath, disk_path, false).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    fn table_with(paths: &[(&str, &str)]) -> VfsOverrideTable {
        let vfs = VfsOverrideTable::new(None);
        for (vpath, disk) in paths {
            vfs.mount(
                &VPath::new(*vpath).unwrap(),
                &OverrideSource::FilePath(PathBuf::from(disk)),
            )
            .unwrap();
        }
        vfs
    }

    #[test]
    fn matches_whole_components_only() {
        let vfs = table_with(&[("data/world/weather.bxml", "/m/weather.bxml")]);
        assert!(vfs
            .resolve_open_path(r"C:\Game\Data\World\Weather.BXML")
            .is_some());
        assert!(vfs.resolve_open_path(r"data/world/weather.bxml").is_some());
        // `xdata\...` is not a component boundary.
        assert!(vfs
            .resolve_open_path(r"C:\Game\xdata\world\weather.bxml")
            .is_none());
        assert!(vfs
            .resolve_open_path(r"C:\Game\world\weather.bxml")
            .is_none());
        assert!(vfs.resolve_open_path("").is_none());
    }

    #[test]
    fn strips_long_path_prefixes_and_whitespace() {
        let vfs = table_with(&[("media/a.modelbin", "/m/a.modelbin")]);
        for raw in [
            r"\\?\C:\Fable\Media\A.modelbin",
            r"\??\C:\Fable\Media\A.modelbin",
            "  C:/Fable/media/a.modelbin ",
        ] {
            assert_eq!(
                vfs.resolve_open_path(raw),
                Some(PathBuf::from("/m/a.modelbin")),
                "{raw}"
            );
        }
    }

    #[test]
    fn longest_suffix_wins() {
        let vfs = table_with(&[("a.bin", "/m/short"), ("media/a.bin", "/m/long")]);
        assert_eq!(
            vfs.resolve_open_path(r"C:\x\media\a.bin"),
            Some(PathBuf::from("/m/long"))
        );
        assert_eq!(
            vfs.resolve_open_path(r"C:\x\other\a.bin"),
            Some(PathBuf::from("/m/short"))
        );
    }

    #[test]
    fn opening_a_mounted_file_itself_is_not_a_game_open() {
        let low = r"C:\Game\FableExtMods\a\assets\Data\x.txt";
        let high = r"C:\Game\FableExtMods\b\assets\Data\x.txt";
        let vfs = table_with(&[("Data/x.txt", low), ("Data/x.txt", high)]);
        let vp = VPath::new("Data/x.txt").unwrap();
        for own in [
            low,
            high,
            r"\\?\C:\Game\FableExtMods\a\assets\Data\x.txt",
            "c:/game/fableextmods/b/assets/data/x.txt",
        ] {
            assert_eq!(vfs.resolve_open_path(own), None, "{own}");
        }
        assert_eq!(vfs.hit_count(&vp), 0);
        assert_eq!(
            vfs.resolve_open_path(r"C:\Game\Data\x.txt"),
            Some(PathBuf::from(high))
        );
        assert_eq!(vfs.hit_count(&vp), 1);
    }

    #[test]
    fn hit_counters_count_redirects_and_survive_remount() {
        let vfs = VfsOverrideTable::new(None);
        let vp = VPath::new("Media/Characters/Hero/body.modelbin").unwrap();
        let h = vfs
            .mount(&vp, &OverrideSource::FilePath(PathBuf::from("/m/body")))
            .unwrap();
        assert_eq!(vfs.hit_count(&vp), 0);

        let raw = wide(r"D:\Fable\media\characters\hero\BODY.modelbin");
        for _ in 0..3 {
            let got = vfs.resolve_wide(&raw, |t| t.disk_path_wide().to_vec());
            let got = got.expect("redirect");
            assert_eq!(got.last(), Some(&0), "wide path is NUL-terminated");
        }
        assert!(vfs
            .resolve_wide(&wide(r"D:\Fable\other.bin"), |_| ())
            .is_none());
        assert_eq!(vfs.hit_count(&vp), 3);

        vfs.unmount(h).unwrap();
        assert!(vfs.resolve_wide(&raw, |_| ()).is_none());
        vfs.mount(&vp, &OverrideSource::FilePath(PathBuf::from("/m/body2")))
            .unwrap();
        vfs.resolve_wide(&raw, |_| ()).unwrap();
        assert_eq!(vfs.hit_count(&vp), 4);
        assert_eq!(
            vfs.hit_counts().get(r"media\characters\hero\body.modelbin"),
            Some(&4)
        );
    }

    #[test]
    fn top_of_stack_is_served() {
        let vfs = VfsOverrideTable::new(None);
        let vp = VPath::new("media/a.bin").unwrap();
        let low = vfs
            .mount(&vp, &OverrideSource::FilePath(PathBuf::from("/m/low")))
            .unwrap();
        let high = vfs
            .mount(&vp, &OverrideSource::FilePath(PathBuf::from("/m/high")))
            .unwrap();
        assert_eq!(
            vfs.resolve_open_path("media/a.bin"),
            Some(PathBuf::from("/m/high"))
        );
        vfs.unmount(high).unwrap();
        assert_eq!(
            vfs.resolve_open_path("media/a.bin"),
            Some(PathBuf::from("/m/low"))
        );
        vfs.unmount(low).unwrap();
    }

    #[test]
    fn spill_policy_never_is_refused_without_writing_to_disk() {
        let dir = tempfile::tempdir().unwrap();
        let vfs = VfsOverrideTable::new(Some(dir.path().to_path_buf()));
        let vp = VPath::new("data/world/derived.bxml").unwrap();
        let err = vfs
            .mount(&vp, &OverrideSource::in_memory_no_spill(&b"secret"[..]))
            .expect_err("loose-file layer must refuse SpillPolicy::Never");
        let msg = err.to_string();
        assert!(
            msg.contains("SpillPolicy::Never"),
            "unexpected error: {msg}"
        );
        assert!(
            fs::read_dir(dir.path()).unwrap().next().is_none(),
            "SpillPolicy::Never must never write to cache dir"
        );
        // Allowed still materializes cleanly.
        let handle = vfs
            .mount(&vp, &OverrideSource::in_memory(&b"authored"[..]))
            .expect("SpillPolicy::Allowed must succeed");
        assert!(vfs.resolve_open_path("data/world/derived.bxml").is_some());
        vfs.unmount(handle).unwrap();
    }
}
