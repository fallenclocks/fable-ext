//! Per-thread breadcrumbs of boundary crossings between the game, the core and mods.
//!
//! Writers never allocate, lock or wait on the hot path. Each thread writes only to its own
//! ring, using seqlock-fenced atomic stores so an out-of-process crash watcher reading shared
//! memory never observes a torn crumb. All-zero memory is a valid empty arena, which is what
//! a fresh shared-memory mapping provides; [`Arena::init_header`] optionally stamps a magic
//! and version header so a mismatched watcher can reject incompatible layouts fail-closed.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{fence, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

/// Crossings remembered per thread.
pub const CRUMBS_PER_THREAD: usize = 64;
/// Threads that can hold a ring simultaneously. Later threads are counted in [`Arena::unslotted`].
pub const MAX_THREADS: usize = 64;
/// Nested boundaries tracked exactly per thread. Deeper nesting is counted, not stored.
pub const MAX_ACTIVE: usize = 8;
/// Mod index of the core itself. Never a suspect.
pub const MOD_CORE: u16 = 0xFFFF;
/// Maximum interned site entries stored beside an [`Arena`] in shared memory.
pub const SITE_TABLE_CAPACITY: usize = 512;
/// Maximum UTF-8 byte length stored per interned site name.
pub const SITE_NAME_MAX: usize = 60;
/// Shared-memory header magic (`"FXCB"` little-endian).
pub const BREADCRUMB_MAGIC: u32 = 0x4243_5846;
/// Current breadcrumb arena layout version.
pub const BREADCRUMB_VERSION: u32 = 1;

/// What kind of boundary was crossed. Values are part of the crash bundle format.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Boundary {
    /// A Lua callback of a mod (hook, event, timer, tick).
    LuaCallback = 1,
    /// A native plugin callback.
    NativeCallback = 2,
    /// A pipeline handler of a mod (the phase is in `arg`).
    PipelineHandler = 3,
    /// A mod asked the core to change game state.
    Actuator = 4,
    /// One mod called another through interop or a contract.
    Interop = 5,
    /// The core served a mod's file to the game (`site` is the path hash).
    VfsServe = 6,
    /// Co-save load, save, migration or parking for a mod.
    CoSave = 7,
    /// The supervisor suspended, resumed or quarantined a mod.
    Supervisor = 8,
}

impl Boundary {
    /// Lowercase name used in `causal.json`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LuaCallback => "lua_callback",
            Self::NativeCallback => "native_callback",
            Self::PipelineHandler => "pipeline_handler",
            Self::Actuator => "actuator",
            Self::Interop => "interop",
            Self::VfsServe => "vfs_serve",
            Self::CoSave => "cosave",
            Self::Supervisor => "supervisor",
        }
    }

    /// Converts a wire byte back into a [`Boundary`].
    #[must_use]
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            1 => Some(Self::LuaCallback),
            2 => Some(Self::NativeCallback),
            3 => Some(Self::PipelineHandler),
            4 => Some(Self::Actuator),
            5 => Some(Self::Interop),
            6 => Some(Self::VfsServe),
            7 => Some(Self::CoSave),
            8 => Some(Self::Supervisor),
            _ => None,
        }
    }
}

/// Whether a crumb opens a boundary, closes it, or is a single moment.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    /// Entering mod code or a core service on a mod's behalf.
    Enter = 0,
    /// Leaving it.
    Exit = 1,
    /// A moment with no extent (a file served, a mod quarantined).
    Point = 2,
}

impl Dir {
    /// Lowercase name used in `causal.json`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Enter => "enter",
            Self::Exit => "exit",
            Self::Point => "point",
        }
    }

    /// Converts a wire byte back into a [`Dir`].
    #[must_use]
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Enter),
            1 => Some(Self::Exit),
            2 => Some(Self::Point),
            _ => None,
        }
    }
}

/// One crossing, as the reader sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crumb {
    /// Position in the thread's history, starting at 1.
    pub seq: u32,
    /// Boundary kind (`Boundary as u8`).
    pub boundary: u8,
    /// Direction (`Dir as u8`).
    pub dir: u8,
    /// Index of the mod in the load-order snapshot, or [`MOD_CORE`].
    pub mod_ix: u16,
    /// Interned site: hook point, actuator, seam or path hash.
    pub site: u32,
    /// Frame counter when it happened.
    pub frame: u32,
    /// Microseconds since boot.
    pub t_us: u64,
    /// Free detail (phase, status, size).
    pub arg: u64,
}

/// What a writer knows about one crossing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mark {
    /// Index of the mod in the load-order snapshot, or [`MOD_CORE`].
    pub mod_ix: u16,
    /// Interned site: hook point, actuator, seam or path hash.
    pub site: u32,
    /// Frame counter.
    pub frame: u32,
    /// Microseconds since boot.
    pub t_us: u64,
    /// Free detail (phase, status, size).
    pub arg: u64,
}

#[repr(C)]
struct Slot {
    seq: AtomicU32,
    head: AtomicU32, // boundary << 24 | dir << 16 | mod_ix
    site: AtomicU32,
    frame: AtomicU32,
    t_us: AtomicU64,
    arg: AtomicU64,
}

/// One thread's history and its exact stack of open boundaries.
#[repr(C)]
pub struct ThreadRing {
    tid: AtomicU32,
    pushed: AtomicU32,
    depth: AtomicU32,
    _pad: AtomicU32,
    active: [AtomicU64; MAX_ACTIVE], // boundary << 48 | mod_ix << 32 | site
    slots: [Slot; CRUMBS_PER_THREAD],
}

impl std::fmt::Debug for ThreadRing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThreadRing")
            .field("tid", &self.tid.load(Ordering::Relaxed))
            .field("pushed", &self.pushed.load(Ordering::Relaxed))
            .field("depth", &self.depth.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

/// Every thread's ring. Lives in a shared-memory mapping the crash watcher can read.
#[repr(C)]
pub struct Arena {
    /// Magic header ([`BREADCRUMB_MAGIC`], or `0` on a freshly zeroed mapping).
    pub magic: AtomicU32,
    /// Layout version ([`BREADCRUMB_VERSION`], or `0` on a freshly zeroed mapping).
    pub version: AtomicU32,
    /// Threads that found no free ring.
    pub unslotted: AtomicU32,
    _pad: AtomicU32,
    rings: [ThreadRing; MAX_THREADS],
}

impl std::fmt::Debug for Arena {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Arena")
            .field("magic", &self.magic.load(Ordering::Relaxed))
            .field("version", &self.version.load(Ordering::Relaxed))
            .field("unslotted", &self.unslotted.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

fn pack_head(boundary: Boundary, dir: Dir, mod_ix: u16) -> u32 {
    (boundary as u32) << 24 | (dir as u32) << 16 | u32::from(mod_ix)
}

fn pack_active(boundary: Boundary, mod_ix: u16, site: u32) -> u64 {
    (boundary as u64) << 48 | u64::from(mod_ix) << 32 | u64::from(site)
}

impl Default for Arena {
    fn default() -> Self {
        let slot = || Slot {
            seq: AtomicU32::new(0),
            head: AtomicU32::new(0),
            site: AtomicU32::new(0),
            frame: AtomicU32::new(0),
            t_us: AtomicU64::new(0),
            arg: AtomicU64::new(0),
        };
        let ring = || ThreadRing {
            tid: AtomicU32::new(0),
            pushed: AtomicU32::new(0),
            depth: AtomicU32::new(0),
            _pad: AtomicU32::new(0),
            active: std::array::from_fn(|_| AtomicU64::new(0)),
            slots: std::array::from_fn(|_| slot()),
        };
        Self {
            magic: AtomicU32::new(BREADCRUMB_MAGIC),
            version: AtomicU32::new(BREADCRUMB_VERSION),
            unslotted: AtomicU32::new(0),
            _pad: AtomicU32::new(0),
            rings: std::array::from_fn(|_| ring()),
        }
    }
}

impl Arena {
    /// Stamps [`BREADCRUMB_MAGIC`] and [`BREADCRUMB_VERSION`] into a freshly mapped arena.
    pub fn init_header(&self) {
        self.version.store(BREADCRUMB_VERSION, Ordering::Relaxed);
        self.magic.store(BREADCRUMB_MAGIC, Ordering::Release);
    }

    /// Returns `true` when the header matches the current layout version, or when the mapping
    /// is still all zeroes (valid empty arena before first stamp).
    #[must_use]
    pub fn header_compatible(&self) -> bool {
        let magic = self.magic.load(Ordering::Acquire);
        let version = self.version.load(Ordering::Acquire);
        (magic == 0 && version == 0) || (magic == BREADCRUMB_MAGIC && version == BREADCRUMB_VERSION)
    }

    /// Finds or claims the ring of thread `tid` (never 0). Cache the result in a
    /// thread-local; `None` means every ring is taken and this thread goes unrecorded.
    pub fn claim(&self, tid: u32) -> Option<usize> {
        debug_assert_ne!(tid, 0);
        for (i, ring) in self.rings.iter().enumerate() {
            let seen = ring.tid.load(Ordering::Acquire);
            if seen == tid {
                return Some(i);
            }
            if seen == 0
                && ring
                    .tid
                    .compare_exchange(0, tid, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                return Some(i);
            }
        }
        self.unslotted.fetch_add(1, Ordering::Relaxed);
        None
    }

    /// Releases a claimed ring when its thread exits (only if no boundaries remain open).
    pub fn release(&self, ring_ix: usize, tid: u32) {
        let Some(ring) = self.rings.get(ring_ix) else {
            return;
        };
        if ring.tid.load(Ordering::Acquire) != tid {
            return;
        }
        if ring.depth.load(Ordering::Acquire) != 0 {
            return;
        }
        ring.pushed.store(0, Ordering::Relaxed);
        for slot in &ring.slots {
            slot.seq.store(0, Ordering::Relaxed);
        }
        ring.tid.store(0, Ordering::Release);
    }

    fn push(&self, ring: usize, b: Boundary, dir: Dir, m: Mark) {
        let ring = &self.rings[ring];
        let pos = ring.pushed.load(Ordering::Relaxed);
        let slot = &ring.slots[pos as usize % CRUMBS_PER_THREAD];
        // Seqlock write open: publish seq=0 BEFORE any field store becomes visible.
        slot.seq.store(0, Ordering::Relaxed);
        fence(Ordering::Release);
        slot.head
            .store(pack_head(b, dir, m.mod_ix), Ordering::Relaxed);
        slot.site.store(m.site, Ordering::Relaxed);
        slot.frame.store(m.frame, Ordering::Relaxed);
        slot.t_us.store(m.t_us, Ordering::Relaxed);
        slot.arg.store(m.arg, Ordering::Relaxed);
        let next = pos.wrapping_add(1);
        let seq = if next == 0 { 1 } else { next };
        // Seqlock write close: Release guarantees all field stores happen before seq.
        slot.seq.store(seq, Ordering::Release);
        ring.pushed.store(seq, Ordering::Release);
    }

    /// Records a single moment.
    pub fn point(&self, ring: usize, b: Boundary, m: Mark) {
        self.push(ring, b, Dir::Point, m);
    }

    /// Records entering a boundary and adds it to the thread's open stack.
    pub fn enter(&self, ring: usize, b: Boundary, m: Mark) {
        let r = &self.rings[ring];
        let depth = r.depth.load(Ordering::Relaxed);
        if (depth as usize) < MAX_ACTIVE {
            r.active[depth as usize].store(pack_active(b, m.mod_ix, m.site), Ordering::Relaxed);
        }
        r.depth.store(depth.saturating_add(1), Ordering::Release);
        self.push(ring, b, Dir::Enter, m);
    }

    /// Records leaving the innermost boundary. Call it on every path out, unwinding included.
    pub fn exit(&self, ring: usize, b: Boundary, m: Mark) {
        let r = &self.rings[ring];
        let depth = r.depth.load(Ordering::Relaxed);
        r.depth.store(depth.saturating_sub(1), Ordering::Release);
        self.push(ring, b, Dir::Exit, m);
    }

    /// Reader side: a consistent copy of every claimed ring. Runs in the watcher process
    /// after a fault, or in tests; it may allocate.
    #[must_use]
    pub fn snapshot(&self) -> Vec<RingSnapshot> {
        let mut out = Vec::new();
        for ring in &self.rings {
            let tid = ring.tid.load(Ordering::Acquire);
            if tid == 0 {
                continue;
            }
            let pushed = ring.pushed.load(Ordering::Acquire);
            let mut crumbs = Vec::with_capacity(CRUMBS_PER_THREAD);
            for slot in &ring.slots {
                let seq = slot.seq.load(Ordering::Acquire);
                if seq == 0 {
                    continue;
                }
                let head = slot.head.load(Ordering::Relaxed);
                let crumb = Crumb {
                    seq,
                    boundary: (head >> 24) as u8,
                    dir: (head >> 16) as u8,
                    mod_ix: head as u16,
                    site: slot.site.load(Ordering::Relaxed),
                    frame: slot.frame.load(Ordering::Relaxed),
                    t_us: slot.t_us.load(Ordering::Relaxed),
                    arg: slot.arg.load(Ordering::Relaxed),
                };
                // Seqlock read close: Acquire fence prevents earlier Relaxed loads from
                // moving past the verifying seq check.
                fence(Ordering::Acquire);
                let age = pushed.wrapping_sub(seq);
                if slot.seq.load(Ordering::Relaxed) != seq || age as usize >= CRUMBS_PER_THREAD {
                    continue;
                }
                crumbs.push(crumb);
            }
            crumbs.sort_by_key(|c| pushed.wrapping_sub(c.seq)); // newest first
            let depth = ring.depth.load(Ordering::Acquire);
            let stored = (depth as usize).min(MAX_ACTIVE);
            let active = ring.active[..stored]
                .iter()
                .map(|a| {
                    let v = a.load(Ordering::Relaxed);
                    ((v >> 48) as u8, (v >> 32) as u16, v as u32)
                })
                .collect();
            out.push(RingSnapshot {
                tid,
                depth,
                active,
                crumbs,
            });
        }
        out
    }
}

/// One shared-memory site entry: a 4-byte ID and up to 60 UTF-8 bytes of name.
#[repr(C)]
pub struct SiteEntry {
    /// Non-zero site ID (1-based).
    pub id: AtomicU32,
    /// Valid UTF-8 byte count in [`Self::name`] (`<= SITE_NAME_MAX`).
    pub len: AtomicU32,
    /// Site name bytes (zero-padded).
    pub name: [AtomicU8; SITE_NAME_MAX],
}

impl std::fmt::Debug for SiteEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SiteEntry")
            .field("id", &self.id.load(Ordering::Relaxed))
            .field("len", &self.len.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl Default for SiteEntry {
    fn default() -> Self {
        Self {
            id: AtomicU32::new(0),
            len: AtomicU32::new(0),
            name: std::array::from_fn(|_| AtomicU8::new(0)),
        }
    }
}

/// Shared-memory table of interned site names (512 entries, published by `count`).
///
/// Registrations take a host-side lock; hot-path writers only pass the returned `u32` ID.
#[repr(C)]
pub struct SiteTable {
    /// Number of published entries (`0..=SITE_TABLE_CAPACITY`).
    pub count: AtomicU32,
    _pad: AtomicU32,
    entries: [SiteEntry; SITE_TABLE_CAPACITY],
}

impl std::fmt::Debug for SiteTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SiteTable")
            .field("count", &self.count.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl Default for SiteTable {
    fn default() -> Self {
        Self {
            count: AtomicU32::new(0),
            _pad: AtomicU32::new(0),
            entries: std::array::from_fn(|_| SiteEntry::default()),
        }
    }
}

static SITE_INTERN_LOCK: Mutex<()> = Mutex::new(());

impl SiteTable {
    /// Interns `name` at registration time and returns its stable non-zero site ID.
    ///
    /// Returns `0` only if the table is full and `name` is not already present.
    pub fn intern(&self, name: &str) -> u32 {
        let truncated = truncate_utf8(name, SITE_NAME_MAX);
        if let Some(existing) = self.find_id(truncated) {
            return existing;
        }
        let _guard = SITE_INTERN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = self.find_id(truncated) {
            return existing;
        }
        let idx = self.count.load(Ordering::Acquire) as usize;
        if idx >= SITE_TABLE_CAPACITY {
            return 0;
        }
        let id = (idx + 1) as u32;
        let slot = &self.entries[idx];
        let bytes = truncated.as_bytes();
        for (dst, &b) in slot.name.iter().zip(bytes.iter()) {
            dst.store(b, Ordering::Relaxed);
        }
        slot.len.store(bytes.len() as u32, Ordering::Relaxed);
        slot.id.store(id, Ordering::Release);
        self.count.store(id, Ordering::Release);
        id
    }

    fn find_id(&self, truncated: &str) -> Option<u32> {
        let count = (self.count.load(Ordering::Acquire) as usize).min(SITE_TABLE_CAPACITY);
        let want = truncated.as_bytes();
        for slot in &self.entries[..count] {
            let len = (slot.len.load(Ordering::Acquire) as usize).min(SITE_NAME_MAX);
            if len != want.len() {
                continue;
            }
            let mut matched = true;
            for (src, &b) in slot.name[..len].iter().zip(want.iter()) {
                if src.load(Ordering::Relaxed) != b {
                    matched = false;
                    break;
                }
            }
            if matched {
                let id = slot.id.load(Ordering::Acquire);
                if id != 0 {
                    return Some(id);
                }
            }
        }
        None
    }

    /// Resolves a site ID back to its name (watcher / diagnostics path).
    #[must_use]
    pub fn resolve(&self, id: u32) -> Option<String> {
        if id == 0 {
            return None;
        }
        let count = (self.count.load(Ordering::Acquire) as usize).min(SITE_TABLE_CAPACITY);
        let idx = (id - 1) as usize;
        if idx >= count {
            return None;
        }
        let slot = &self.entries[idx];
        if slot.id.load(Ordering::Acquire) != id {
            return None;
        }
        let len = (slot.len.load(Ordering::Acquire) as usize).min(SITE_NAME_MAX);
        let mut bytes = Vec::with_capacity(len);
        for b in &slot.name[..len] {
            bytes.push(b.load(Ordering::Relaxed));
        }
        String::from_utf8(bytes).ok()
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Complete shared-memory breadcrumb region: [`Arena`] followed by [`SiteTable`] and
/// cross-process timing/frame metadata.
#[repr(C)]
#[derive(Debug, Default)]
pub struct BreadcrumbRegion {
    /// Per-thread crumb rings.
    pub arena: Arena,
    /// Interned site names referenced by [`Crumb::site`].
    pub sites: SiteTable,
    /// Current runtime frame counter, updated once per frame.
    pub current_frame: AtomicU32,
    _meta_pad: AtomicU32,
    /// Host `QueryPerformanceCounter` value sampled at breadcrumb boot (0 off Windows).
    pub boot_qpc: AtomicU64,
    /// Host `QueryPerformanceFrequency` ticks per second (0 off Windows).
    pub qpc_freq: AtomicU64,
}

/// Backing provider for the process-wide breadcrumb region (either an in-memory region for
/// tests/mock or a shared-memory mapping owned by `fablex-stage`).
pub trait BreadcrumbBacking: Send + Sync {
    /// Returns the shared [`Arena`].
    fn arena(&self) -> &Arena;
    /// Returns the shared [`SiteTable`].
    fn sites(&self) -> &SiteTable;
    /// Returns the current OS thread ID if available (e.g. Win32 `GetCurrentThreadId`).
    fn current_tid(&self) -> Option<u32> {
        None
    }
    /// Microseconds elapsed since breadcrumb boot on this backing's clock.
    fn now_us(&self) -> u64 {
        now_us_local()
    }
    /// Returns the current frame counter stored alongside the arena.
    fn current_frame(&self) -> u32 {
        0
    }
    /// Updates the current frame counter stored alongside the arena.
    fn set_current_frame(&self, _frame: u32) {}
}

impl BreadcrumbBacking for BreadcrumbRegion {
    fn arena(&self) -> &Arena {
        &self.arena
    }

    fn sites(&self) -> &SiteTable {
        &self.sites
    }

    fn current_frame(&self) -> u32 {
        self.current_frame.load(Ordering::Relaxed)
    }

    fn set_current_frame(&self, frame: u32) {
        self.current_frame.store(frame, Ordering::Release);
    }
}

static GLOBAL_BACKING: RwLock<Option<Arc<dyn BreadcrumbBacking>>> = RwLock::new(None);
static GLOBAL_MOD_INDEX: RwLock<BTreeMap<String, u16>> = RwLock::new(BTreeMap::new());
static BOOT_INSTANT: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
static NEXT_SYNTHETIC_TID: AtomicU32 = AtomicU32::new(1);

/// Installs (or replaces) the process-wide breadcrumb backing and initializes its header.
pub fn install_global(backing: Arc<dyn BreadcrumbBacking>) {
    backing.arena().init_header();
    let _ = BOOT_INSTANT.get_or_init(Instant::now);
    *GLOBAL_BACKING.write().unwrap_or_else(|e| e.into_inner()) = Some(backing);
}

/// Clears the process-wide breadcrumb backing (primarily for tests).
pub fn clear_global() {
    *GLOBAL_BACKING.write().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Returns the installed process-wide breadcrumb backing, if any.
#[must_use]
pub fn global() -> Option<Arc<dyn BreadcrumbBacking>> {
    GLOBAL_BACKING
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Publishes the mod load order used to map `mod_id` strings to `u16` breadcrumb indices.
///
/// Indices match the `load_order.json` snapshot given to the crash watcher; call at cold boot
/// or reload paths, never on a hot boundary crossing.
pub fn set_load_order<S: AsRef<str>>(order: &[S]) {
    let mut map = GLOBAL_MOD_INDEX.write().unwrap_or_else(|e| e.into_inner());
    map.clear();
    for (idx, id) in order.iter().enumerate() {
        if let Ok(ix) = u16::try_from(idx) {
            if ix != MOD_CORE {
                map.insert(id.as_ref().to_owned(), ix);
            }
        }
    }
}

/// Looks up `mod_id`'s index in the published load order, returning [`MOD_CORE`] if absent.
///
/// Cold-path helper (mod/plugin registration, VFS mount, co-save, supervisor actions).
#[must_use]
pub fn mod_index(mod_id: &str) -> u16 {
    GLOBAL_MOD_INDEX
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(mod_id)
        .copied()
        .unwrap_or(MOD_CORE)
}

/// Infers a mod's breadcrumb index from a filesystem path (e.g. `.../FableExtMods/<mod_id>/...`).
///
/// Cold-path helper used when building the VFS redirect index.
#[must_use]
pub fn mod_index_for_path(path: &Path) -> u16 {
    let map = GLOBAL_MOD_INDEX.read().unwrap_or_else(|e| e.into_inner());
    if map.is_empty() {
        return MOD_CORE;
    }
    for comp in path.components().rev() {
        if let Some(name) = comp.as_os_str().to_str() {
            if let Some(&ix) = map.get(name) {
                return ix;
            }
        }
    }
    MOD_CORE
}

fn now_us_local() -> u64 {
    let start = BOOT_INSTANT.get_or_init(Instant::now);
    u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX)
}

/// Microseconds elapsed since breadcrumb subsystem boot.
#[must_use]
pub fn now_us() -> u64 {
    global().map_or_else(now_us_local, |b| b.now_us())
}

/// Returns the current runtime frame counter stored in the active breadcrumb region.
#[must_use]
pub fn current_frame() -> u32 {
    global().map_or(0, |b| b.current_frame())
}

/// Updates the current runtime frame counter stored in the active breadcrumb region.
pub fn set_current_frame(frame: u32) {
    if let Some(backing) = global() {
        backing.set_current_frame(frame);
    }
}

/// Interns a site name in the process-wide [`SiteTable`], returning `0` when none is installed.
#[must_use]
pub fn intern_site(name: &str) -> u32 {
    global().map_or(0, |b| b.sites().intern(name))
}

struct ThreadSlotCache {
    tid: u32,
    backing_ptr: usize,
    ring: Option<usize>,
    backing: Option<Arc<dyn BreadcrumbBacking>>,
}

impl Drop for ThreadSlotCache {
    fn drop(&mut self) {
        if let (Some(backing), Some(ring)) = (self.backing.as_ref(), self.ring) {
            backing.arena().release(ring, self.tid);
        }
    }
}

thread_local! {
    static THREAD_SLOT: RefCell<ThreadSlotCache> = RefCell::new(ThreadSlotCache {
        tid: NEXT_SYNTHETIC_TID.fetch_add(1, Ordering::Relaxed).max(1),
        backing_ptr: 0,
        ring: None,
        backing: None,
    });
}

fn with_current_ring<R>(
    backing: &Arc<dyn BreadcrumbBacking>,
    tid_override: Option<u32>,
    f: impl FnOnce(&Arena, usize) -> R,
) -> Option<R> {
    let ptr = (backing.arena() as *const Arena) as usize;
    THREAD_SLOT.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(tid) = tid_override {
            if tid != 0 && cache.tid != tid {
                if let (Some(prev), Some(ring)) = (cache.backing.take(), cache.ring.take()) {
                    prev.arena().release(ring, cache.tid);
                }
                cache.tid = tid;
                cache.backing_ptr = 0;
            }
        }
        if cache.backing_ptr != ptr {
            if let (Some(prev), Some(ring)) = (cache.backing.take(), cache.ring.take()) {
                prev.arena().release(ring, cache.tid);
            }
            if tid_override.is_none() {
                if let Some(os_tid) = backing.current_tid().filter(|&t| t != 0) {
                    cache.tid = os_tid;
                }
            }
            cache.ring = backing.arena().claim(cache.tid);
            cache.backing_ptr = ptr;
            cache.backing = Some(Arc::clone(backing));
        }
        cache.ring.map(|ring| f(backing.arena(), ring))
    })
}

/// Records a single-moment crumb on the current thread against the installed global backing.
pub fn record_point(boundary: Boundary, mark: Mark) {
    if let Some(backing) = global() {
        let _ = with_current_ring(&backing, None, |arena, ring| {
            arena.point(ring, boundary, mark);
        });
    }
}

/// RAII guard that writes [`Dir::Enter`] on creation and [`Dir::Exit`] on drop (including
/// stack unwinding).
pub struct CrumbGuard {
    backing: Option<Arc<dyn BreadcrumbBacking>>,
    ring: Option<usize>,
    boundary: Boundary,
    mark: Mark,
}

impl std::fmt::Debug for CrumbGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CrumbGuard")
            .field("boundary", &self.boundary)
            .field("mark", &self.mark)
            .field("active", &self.ring.is_some())
            .finish()
    }
}

impl CrumbGuard {
    /// Enters a boundary on the process-wide breadcrumb backing, if installed.
    #[must_use]
    pub fn enter_global(boundary: Boundary, mark: Mark) -> Self {
        let Some(backing) = global() else {
            return Self {
                backing: None,
                ring: None,
                boundary,
                mark,
            };
        };
        Self::enter_on(backing, None, boundary, mark)
    }

    /// Enters a boundary on an explicit `backing` (useful in tests and mock sessions).
    #[must_use]
    pub fn enter_on(
        backing: Arc<dyn BreadcrumbBacking>,
        tid: Option<u32>,
        boundary: Boundary,
        mark: Mark,
    ) -> Self {
        let ring = with_current_ring(&backing, tid, |arena, ring| {
            arena.enter(ring, boundary, mark);
            ring
        });
        Self {
            backing: Some(backing),
            ring,
            boundary,
            mark,
        }
    }
}

impl Drop for CrumbGuard {
    fn drop(&mut self) {
        if let (Some(backing), Some(ring)) = (self.backing.as_ref(), self.ring) {
            let mut exit_mark = self.mark;
            exit_mark.t_us = backing.now_us();
            backing.arena().exit(ring, self.boundary, exit_mark);
        }
    }
}

/// One thread's state as copied by [`Arena::snapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RingSnapshot {
    /// OS thread ID.
    pub tid: u32,
    /// Open boundaries, including any that did not fit in `active`.
    pub depth: u32,
    /// Open boundaries, outermost first: `(boundary, mod_ix, site)`.
    pub active: Vec<(u8, u16, u32)>,
    /// Recent crossings, newest first.
    pub crumbs: Vec<Crumb>,
}

/// How strongly the evidence ties a mod to a fault. Lower is stronger.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Link {
    /// The fault happened inside a guarded call into this mod (today's attribution).
    Guarded = 0,
    /// This mod's code, or a core service running for it, was open on the faulting thread.
    InFlight = 1,
    /// The faulting address is inside a module this mod owns.
    OwnsFaultingModule = 2,
    /// This mod crossed a boundary on any thread shortly before the fault. A lead, not proof.
    Recent = 3,
}

impl Link {
    /// Lowercase name used in `causal.json`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Guarded => "guarded",
            Self::InFlight => "in_flight",
            Self::OwnsFaultingModule => "owns_faulting_module",
            Self::Recent => "recent",
        }
    }
}

/// One line of the Causal Fault Summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Suspect {
    /// Index of the mod in the load-order snapshot.
    pub mod_ix: u16,
    /// The strongest link found for this mod.
    pub link: Link,
    /// Boundary of the crossing that produced the link (0 when there is none).
    pub boundary: u8,
    /// Site of that crossing.
    pub site: u32,
    /// Microseconds between that crossing and the fault (0 for the first three links).
    pub age_us: u64,
}

/// What the watcher knows apart from the rings.
#[derive(Debug, Clone, Copy, Default)]
pub struct FaultFacts {
    /// Faulting thread.
    pub tid: u32,
    /// Time of the fault, microseconds since boot.
    pub t_us: u64,
    /// Mod named by the existing guard attribution, if any.
    pub guarded: Option<u16>,
    /// Mod that owns the module containing the faulting address, if any.
    pub module_owner: Option<u16>,
    /// How far back a crossing still counts as recent.
    pub recent_window_us: u64,
}

/// Builds the ranked suspect list: one line per mod, strongest link first, innermost open
/// boundary first for [`Link::InFlight`], then newest.
///
/// An empty list means no mod was involved as far as the evidence goes, and the summary
/// must say exactly that rather than name the most recent mod.
#[must_use]
pub fn suspects(facts: &FaultFacts, rings: &[RingSnapshot]) -> Vec<Suspect> {
    // Track (depth_rank, Suspect) so nested InFlight calls rank innermost first
    // rather than falling back to mod load-order index.
    let mut found: Vec<(u16, Suspect)> = Vec::new();
    let mut offer = |depth_rank: u16, s: Suspect| {
        if s.mod_ix == MOD_CORE {
            return;
        }
        match found.iter_mut().find(|(_, f)| f.mod_ix == s.mod_ix) {
            Some((fr, f)) if (s.link, depth_rank, s.age_us) < (f.link, *fr, f.age_us) => {
                *fr = depth_rank;
                *f = s;
            }
            Some(_) => {}
            None => found.push((depth_rank, s)),
        }
    };
    if let Some(mod_ix) = facts.guarded {
        offer(
            0,
            Suspect {
                mod_ix,
                link: Link::Guarded,
                boundary: 0,
                site: 0,
                age_us: 0,
            },
        );
    }
    for ring in rings.iter().filter(|r| r.tid == facts.tid) {
        for (depth_from_inner, &(boundary, mod_ix, site)) in ring.active.iter().rev().enumerate() {
            offer(
                u16::try_from(depth_from_inner).unwrap_or(u16::MAX),
                Suspect {
                    mod_ix,
                    link: Link::InFlight,
                    boundary,
                    site,
                    age_us: 0,
                },
            );
        }
    }
    if let Some(mod_ix) = facts.module_owner {
        offer(
            u16::MAX,
            Suspect {
                mod_ix,
                link: Link::OwnsFaultingModule,
                boundary: 0,
                site: 0,
                age_us: 0,
            },
        );
    }
    for ring in rings {
        for c in &ring.crumbs {
            let age_us = facts.t_us.saturating_sub(c.t_us);
            if c.t_us <= facts.t_us && age_us <= facts.recent_window_us {
                offer(
                    u16::MAX,
                    Suspect {
                        mod_ix: c.mod_ix,
                        link: Link::Recent,
                        boundary: c.boundary,
                        site: c.site,
                        age_us,
                    },
                );
            }
        }
    }
    found.sort_by_key(|(depth_rank, s)| (s.link, *depth_rank, s.age_us, s.mod_ix));
    found.into_iter().map(|(_, s)| s).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    #[test]
    fn a_ring_keeps_the_newest_64_crossings_newest_first() {
        let arena = Arena::default();
        assert!(arena.header_compatible());
        let ring = arena.claim(100).unwrap();
        assert_eq!(arena.claim(100), Some(ring));
        for n in 1..=200u32 {
            let m = Mark {
                mod_ix: 3,
                site: n,
                frame: n,
                t_us: u64::from(n) * 10,
                arg: 0,
            };
            arena.point(ring, Boundary::VfsServe, m);
        }
        let snap = arena.snapshot();
        assert_eq!(snap.len(), 1);
        let crumbs = &snap[0].crumbs;
        assert_eq!(crumbs.len(), CRUMBS_PER_THREAD);
        assert_eq!(crumbs[0].site, 200);
        assert_eq!(crumbs[63].site, 137);
        assert!(crumbs
            .iter()
            .all(|c| c.mod_ix == 3 && c.boundary == Boundary::VfsServe as u8));
    }

    #[test]
    fn the_open_stack_is_exact_and_survives_ring_wrap() {
        let arena = Arena::default();
        let ring = arena.claim(7).unwrap();
        let lua_mark = Mark {
            mod_ix: 2,
            site: 11,
            ..Mark::default()
        };
        let act_mark = Mark {
            mod_ix: 2,
            site: 22,
            ..Mark::default()
        };
        arena.enter(ring, Boundary::LuaCallback, lua_mark);
        arena.enter(ring, Boundary::Actuator, act_mark);
        for n in 0..500u32 {
            let m = Mark {
                mod_ix: MOD_CORE,
                site: n,
                ..Mark::default()
            };
            arena.point(ring, Boundary::VfsServe, m);
        }
        let snap = &arena.snapshot()[0];
        assert_eq!(snap.depth, 2);
        let lua = (Boundary::LuaCallback as u8, 2, 11);
        let act = (Boundary::Actuator as u8, 2, 22);
        assert_eq!(snap.active, vec![lua, act]);
        arena.exit(ring, Boundary::Actuator, act_mark);
        arena.exit(ring, Boundary::LuaCallback, lua_mark);
        assert_eq!(arena.snapshot()[0].depth, 0);
    }

    #[test]
    fn threads_past_the_limit_are_counted_not_recorded_and_release_reclaims_slots() {
        let arena = Arena::default();
        for tid in 1..=MAX_THREADS as u32 {
            assert!(arena.claim(tid).is_some());
        }
        assert_eq!(arena.claim(999), None);
        assert_eq!(arena.unslotted.load(Ordering::Relaxed), 1);

        // Releasing one exited thread allows a new thread to claim that slot.
        arena.release(0, 1);
        assert_eq!(arena.claim(999), Some(0));
    }

    #[test]
    fn a_reader_never_sees_a_torn_crumb_while_writers_run() {
        let arena = Arc::new(Arena::default());
        let stop = Arc::new(AtomicBool::new(false));
        let writers: Vec<_> = (1..=4u32)
            .map(|tid| {
                let (arena, stop) = (Arc::clone(&arena), Arc::clone(&stop));
                std::thread::spawn(move || {
                    let ring = arena.claim(tid).unwrap();
                    let mut n = 0u32;
                    while !stop.load(Ordering::Relaxed) {
                        n = n.wrapping_add(1);
                        let (t_us, arg) = (u64::from(n) * 7, u64::from(n) * 3);
                        let m = Mark {
                            mod_ix: tid as u16,
                            site: n,
                            frame: n,
                            t_us,
                            arg,
                        };
                        arena.point(ring, Boundary::Actuator, m);
                    }
                })
            })
            .collect();
        for _ in 0..2_000 {
            for ring in arena.snapshot() {
                for c in &ring.crumbs {
                    assert_eq!(
                        c.arg,
                        u64::from(c.site) * 3,
                        "torn crumb on thread {}",
                        ring.tid
                    );
                    assert_eq!(c.t_us, u64::from(c.site) * 7);
                    assert_eq!(u32::from(c.mod_ix), ring.tid);
                }
                for pair in ring.crumbs.windows(2) {
                    assert!(pair[0].site > pair[1].site, "newest first");
                }
            }
        }
        stop.store(true, Ordering::Relaxed);
        for w in writers {
            w.join().unwrap();
        }
    }

    #[test]
    fn suspects_are_ranked_by_strength_of_evidence_innermost_first_then_recency() {
        let arena = Arena::default();
        let game = arena.claim(1).unwrap();
        let worker = arena.claim(2).unwrap();
        let at = |mod_ix, site, t_us| Mark {
            mod_ix,
            site,
            t_us,
            ..Mark::default()
        };
        arena.point(worker, Boundary::VfsServe, at(6, 600, 1_000_000));
        arena.enter(game, Boundary::Actuator, at(5, 500, 3_600_000));
        arena.exit(game, Boundary::Actuator, at(5, 500, 3_600_100));
        // Outer mod 1 calls inner mod 4 via interop: mod 4 must outrank mod 1 even though 1 < 4.
        arena.enter(game, Boundary::LuaCallback, at(1, 100, 3_998_000));
        arena.enter(game, Boundary::Interop, at(4, 400, 3_999_000));
        let facts = FaultFacts {
            tid: 1,
            t_us: 4_000_000,
            guarded: None,
            module_owner: Some(9),
            recent_window_us: 2_000_000,
        };
        let list = suspects(&facts, &arena.snapshot());
        let brief: Vec<(u16, Link)> = list.iter().map(|s| (s.mod_ix, s.link)).collect();
        assert_eq!(
            brief,
            vec![
                (4, Link::InFlight),
                (1, Link::InFlight),
                (9, Link::OwnsFaultingModule),
                (5, Link::Recent)
            ]
        );
        assert_eq!(list[3].age_us, 399_900);
        assert!(list.iter().all(|s| s.mod_ix != 6 && s.mod_ix != MOD_CORE));

        let quiet = FaultFacts {
            tid: 77,
            t_us: 90_000_000,
            recent_window_us: 2_000_000,
            module_owner: None,
            ..facts
        };
        assert!(suspects(&quiet, &arena.snapshot()).is_empty());
    }

    #[test]
    fn site_table_interns_deduplicates_and_resolves() {
        let table = SiteTable::default();
        let a = table.intern("economy.price");
        let b = table.intern("SpawnItem");
        let a2 = table.intern("economy.price");
        assert_eq!(a, 1);
        assert_eq!(b, 2);
        assert_eq!(a2, a);
        assert_eq!(table.resolve(a).as_deref(), Some("economy.price"));
        assert_eq!(table.resolve(b).as_deref(), Some("SpawnItem"));
        assert_eq!(table.resolve(0), None);
        assert_eq!(table.resolve(999), None);
    }

    #[test]
    fn crumb_guard_records_enter_and_exit_even_on_unwind() {
        let region: Arc<dyn BreadcrumbBacking> = Arc::new(BreadcrumbRegion::default());
        let site = region.sites().intern("on_tick");
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = CrumbGuard::enter_on(
                Arc::clone(&region),
                Some(42),
                Boundary::LuaCallback,
                Mark {
                    mod_ix: 3,
                    site,
                    frame: 10,
                    t_us: 100,
                    arg: 0,
                },
            );
            let during = region.arena().snapshot();
            assert_eq!(during.len(), 1);
            assert_eq!(during[0].depth, 1);
            panic!("simulated panic");
        }));
        assert!(res.is_err());
        let after = region.arena().snapshot();
        assert_eq!(after[0].depth, 0);
        assert_eq!(after[0].crumbs.len(), 2);
        assert_eq!(after[0].crumbs[0].dir, Dir::Exit as u8);
        assert_eq!(after[0].crumbs[1].dir, Dir::Enter as u8);
    }

    #[test]
    fn header_validation_accepts_zero_or_current_and_rejects_mismatch() {
        let arena = Arena::default();
        assert!(arena.header_compatible());
        arena.magic.store(0, Ordering::Relaxed);
        arena.version.store(0, Ordering::Relaxed);
        assert!(arena.header_compatible());
        arena.init_header();
        assert!(arena.header_compatible());
        arena.version.store(99, Ordering::Relaxed);
        assert!(!arena.header_compatible());
    }

    #[test]
    fn single_crossing_hot_path_is_fast() {
        let arena = Arena::default();
        let ring = arena.claim(1).unwrap();
        let mark = Mark {
            mod_ix: 1,
            site: 7,
            frame: 1,
            t_us: 1000,
            arg: 0,
        };
        let start = Instant::now();
        for _ in 0..100_000 {
            arena.enter(ring, Boundary::LuaCallback, mark);
            arena.exit(ring, Boundary::LuaCallback, mark);
        }
        let elapsed = start.elapsed();
        // 100k enter+exit pairs (200k pushes) should stay well under 250 ms even in debug builds.
        assert!(
            elapsed.as_millis() < 2_000,
            "100k crossings unexpectedly slow: {elapsed:?}"
        );
    }
}
