//! Engine-independent save-boundary seam and zero-allocation Level 0 save-folder classifier
//! (work order `F-27`).
//!
//! Shaped after `sledgehammer-io/src/save.rs`:
//! - [`SaveBoundary`] dispatches priority-ordered before-save callbacks just before the game's
//!   save routine runs, returns a [`SaveBoundaryGuard`] held across the native call, and always
//!   dispatches after-save callbacks with `succeeded: bool` when finished or dropped.
//! - [`SaveDirObserver`] provides the Level 0 trigger: pre-encodes `[lifecycle] save_dir` to
//!   lowercase UTF-16 once at boot so `CreateFileW` / `RedirectPolicy` detours can classify and
//!   record save-folder opens without allocating on the heap.

use std::cell::Cell;
use std::fmt;
use std::marker::PhantomData;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

/// Classification of the native save operation entering a save boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SaveKind {
    /// Player-initiated manual save.
    Manual,
    /// Game-initiated automatic save (checkpoint, transition, timer).
    Auto,
    /// Quick-save hotkey or command.
    Quick,
    /// Save kind could not be determined by the hook.
    #[default]
    Unknown,
}

/// Context passed to before-save subscribers on [`SaveBoundary`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SaveBoundaryContext {
    /// Monotonic save-boundary sequence number assigned by the bus.
    pub sequence: u64,
    /// Classification of the save operation.
    pub kind: SaveKind,
    /// Save file path captured from hook arguments, when available.
    pub path: Option<PathBuf>,
}

/// Context passed to after-save subscribers on [`SaveBoundary`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AfterSaveContext {
    /// Context captured when entering this save boundary.
    pub before: SaveBoundaryContext,
    /// `true` when the native save returned normally; `false` on failure or unwind.
    pub succeeded: bool,
}

/// Handle returned when subscribing to [`SaveBoundary`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SaveBoundaryHandle(pub u64);

/// Callback run just before the game's native save serializes state.
pub type BeforeSaveCallback = Arc<dyn Fn(&SaveBoundaryContext) + Send + Sync>;

/// Callback run just after the game's native save finishes (or unwinds).
pub type AfterSaveCallback = Arc<dyn Fn(&AfterSaveContext) + Send + Sync>;

struct Entry<T> {
    handle: SaveBoundaryHandle,
    priority: i32,
    seq: u64,
    cb: T,
}

/// Engine-independent save-boundary callback bus.
pub struct SaveBoundary {
    before: RwLock<Vec<Entry<BeforeSaveCallback>>>,
    after: RwLock<Vec<Entry<AfterSaveCallback>>>,
    next_id: AtomicU64,
    next_seq: AtomicU64,
    completed: AtomicU64,
}

impl fmt::Debug for SaveBoundary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SaveBoundary")
            .field("completed", &self.completed.load(Ordering::Acquire))
            .finish()
    }
}

impl Default for SaveBoundary {
    fn default() -> Self {
        Self::new()
    }
}

thread_local! {
    static IN_SAVE_BOUNDARY: Cell<bool> = const { Cell::new(false) };
}

impl SaveBoundary {
    /// Creates an empty [`SaveBoundary`] bus.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            before: RwLock::new(Vec::new()),
            after: RwLock::new(Vec::new()),
            next_id: AtomicU64::new(1),
            next_seq: AtomicU64::new(1),
            completed: AtomicU64::new(0),
        }
    }

    /// Registers a before-save callback at `priority` (lower priority runs first; ties by registration order).
    pub fn on_before_save(&self, priority: i32, cb: BeforeSaveCallback) -> SaveBoundaryHandle {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let handle = SaveBoundaryHandle(id);
        let mut guard = self.before.write().unwrap_or_else(|e| e.into_inner());
        guard.push(Entry {
            handle,
            priority,
            seq: id,
            cb,
        });
        guard.sort_by_key(|e| (e.priority, e.seq));
        handle
    }

    /// Registers an after-save callback at `priority` (lower priority runs first; ties by registration order).
    pub fn on_after_save(&self, priority: i32, cb: AfterSaveCallback) -> SaveBoundaryHandle {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let handle = SaveBoundaryHandle(id);
        let mut guard = self.after.write().unwrap_or_else(|e| e.into_inner());
        guard.push(Entry {
            handle,
            priority,
            seq: id,
            cb,
        });
        guard.sort_by_key(|e| (e.priority, e.seq));
        handle
    }

    /// Unregisters a before-save callback handle.
    pub fn unregister_before_save(&self, handle: SaveBoundaryHandle) -> bool {
        let mut guard = self.before.write().unwrap_or_else(|e| e.into_inner());
        let before = guard.len();
        guard.retain(|e| e.handle != handle);
        guard.len() != before
    }

    /// Unregisters an after-save callback handle.
    pub fn unregister_after_save(&self, handle: SaveBoundaryHandle) -> bool {
        let mut guard = self.after.write().unwrap_or_else(|e| e.into_inner());
        let before = guard.len();
        guard.retain(|e| e.handle != handle);
        guard.len() != before
    }

    /// Returns `true` when the current thread is already inside an active save boundary.
    #[must_use]
    pub fn in_save(&self) -> bool {
        IN_SAVE_BOUNDARY.try_with(Cell::get).unwrap_or(true)
    }

    /// Number of outer save boundaries that have completed their after-save phase.
    #[must_use]
    pub fn completed_count(&self) -> u64 {
        self.completed.load(Ordering::Acquire)
    }

    /// Enters a save boundary on the current thread and fires all before-save callbacks.
    ///
    /// Returns `None` if this thread is already inside a save boundary so state is never
    /// double-stripped or double-restored. Hold the returned [`SaveBoundaryGuard`] across the
    /// native save call and finish it with [`SaveBoundaryGuard::finish`] (or let `Drop` finish
    /// with `succeeded = false`).
    #[must_use = "SaveBoundaryGuard dispatches after-save callbacks on Drop"]
    pub fn enter_save(
        &self,
        kind: SaveKind,
        path: Option<PathBuf>,
    ) -> Option<SaveBoundaryGuard<'_>> {
        let entered = IN_SAVE_BOUNDARY
            .try_with(|active| {
                if active.get() {
                    false
                } else {
                    active.set(true);
                    true
                }
            })
            .unwrap_or(false);
        if !entered {
            return None;
        }

        let sequence = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let context = SaveBoundaryContext {
            sequence,
            kind,
            path,
        };
        let callbacks: Vec<BeforeSaveCallback> = {
            let guard = self.before.read().unwrap_or_else(|e| e.into_inner());
            guard.iter().map(|e| Arc::clone(&e.cb)).collect()
        };
        for cb in callbacks {
            let _ = std::panic::catch_unwind(AssertUnwindSafe(|| cb(&context)));
        }

        Some(SaveBoundaryGuard {
            bus: self,
            context,
            succeeded: false,
            finished: false,
            _not_send: PhantomData,
        })
    }

    fn dispatch_after(&self, context: &AfterSaveContext) {
        let callbacks: Vec<AfterSaveCallback> = {
            let guard = self.after.read().unwrap_or_else(|e| e.into_inner());
            guard.iter().map(|e| Arc::clone(&e.cb)).collect()
        };
        for cb in callbacks {
            let _ = std::panic::catch_unwind(AssertUnwindSafe(|| cb(context)));
        }
        self.completed.fetch_add(1, Ordering::Release);
    }
}

/// RAII guard returned by [`SaveBoundary::enter_save`].
///
/// Dropping without calling [`Self::finish`] or [`Self::mark_succeeded`] dispatches after-save
/// callbacks with `succeeded = false`.
#[derive(Debug)]
pub struct SaveBoundaryGuard<'a> {
    bus: &'a SaveBoundary,
    context: SaveBoundaryContext,
    succeeded: bool,
    finished: bool,
    _not_send: PhantomData<*mut ()>,
}

impl SaveBoundaryGuard<'_> {
    /// Returns the context captured on entry.
    #[must_use]
    pub fn context(&self) -> &SaveBoundaryContext {
        &self.context
    }

    /// Marks the native save as having succeeded so dropping the guard reports `succeeded = true`.
    pub fn mark_succeeded(&mut self) {
        self.succeeded = true;
    }

    /// Explicitly finishes the save boundary with `succeeded` and runs after-save callbacks.
    pub fn finish(mut self, succeeded: bool) {
        self.succeeded = succeeded;
        self.complete();
    }

    fn complete(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        let after = AfterSaveContext {
            before: self.context.clone(),
            succeeded: self.succeeded,
        };
        self.bus.dispatch_after(&after);
        let _ = IN_SAVE_BOUNDARY.try_with(|active| active.set(false));
    }
}

impl Drop for SaveBoundaryGuard<'_> {
    fn drop(&mut self) {
        self.complete();
    }
}

static GLOBAL_SAVE_BOUNDARY: OnceLock<SaveBoundary> = OnceLock::new();

/// Process-wide [`SaveBoundary`] seam shared by lifecycle detours and runtime subscribers.
#[must_use]
pub fn save_boundary() -> &'static SaveBoundary {
    GLOBAL_SAVE_BOUNDARY.get_or_init(SaveBoundary::new)
}

// -----------------------------------------------------------------------------
// Level 0 trigger: zero-allocation UTF-16 save-folder classifier & fixed ring.
// -----------------------------------------------------------------------------

/// Classification of a Level 0 file open under `[lifecycle] save_dir`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SaveFileEventKind {
    /// File under `save_dir` opened for reading.
    Read,
    /// File under `save_dir` opened with write/create/truncate access.
    Write,
}

/// Fixed capacity of the zero-allocation Level 0 save-open observation ring.
const SAVE_WATCH_RING_CAP: usize = 16;
/// Fixed UTF-16 buffer length per ring slot (zero heap allocation on the hook path).
const SAVE_WATCH_MAX_UTF16: usize = 512;

/// Pre-encoded UTF-16 prefix matcher for `[lifecycle] save_dir`.
#[derive(Debug, Clone)]
pub struct SaveDirMatcher {
    /// Lowercase Windows-backslash-normalized prefix ending with `'\\'` (without `\\?\`).
    prefix_utf16: Vec<u16>,
}

const IGNORED_SUFFIXES: &[&[u8]] = &[
    b".fablex",
    b".fablex.bak",
    b".fablex.pending",
    b".fablex.pending.unread",
    b".fablex.unread",
    b".tmp",
    b".corrupt",
];

#[inline]
fn is_rolling_backup_wide(wide: &[u16]) -> bool {
    let mut end = wide.len();
    while end > 0 && (b'0' as u16..=b'9' as u16).contains(&wide[end - 1]) {
        end -= 1;
    }
    end < wide.len() && ends_with_ascii_ci_wide(&wide[..end], b".fablex.bak.")
}

#[inline]
fn norm_u16(c: u16) -> u16 {
    if c == b'/' as u16 {
        b'\\' as u16
    } else if (b'A' as u16..=b'Z' as u16).contains(&c) {
        c + 32
    } else {
        c
    }
}

#[inline]
fn strip_win32_device_prefix(mut wide: &[u16]) -> &[u16] {
    // Strip trailing NULs if any.
    while wide.last() == Some(&0) {
        wide = &wide[..wide.len() - 1];
    }
    // Strip `\\?\` or `\??\` extended path prefix without allocating.
    if wide.len() >= 4
        && (wide[0] == b'\\' as u16 || wide[0] == b'/' as u16)
        && ((wide[1] == b'\\' as u16 && wide[2] == b'?' as u16)
            || (wide[1] == b'?' as u16 && wide[2] == b'?' as u16))
        && (wide[3] == b'\\' as u16 || wide[3] == b'/' as u16)
    {
        &wide[4..]
    } else {
        wide
    }
}

#[inline]
fn ends_with_ascii_ci_wide(wide: &[u16], suffix_lower: &[u8]) -> bool {
    if wide.len() < suffix_lower.len() {
        return false;
    }
    let tail = &wide[wide.len() - suffix_lower.len()..];
    for (&u, &b) in tail.iter().zip(suffix_lower.iter()) {
        if norm_u16(u) != u16::from(b) {
            return false;
        }
    }
    true
}

impl SaveDirMatcher {
    /// Builds a matcher for `save_dir` (allocates once at configuration time, never on the hook path).
    #[must_use]
    pub fn new(save_dir: &Path) -> Option<Self> {
        let raw: Vec<u16> = save_dir
            .as_os_str()
            .to_string_lossy()
            .encode_utf16()
            .collect();
        let trimmed = strip_win32_device_prefix(&raw);
        let mut prefix_utf16: Vec<u16> = trimmed.iter().copied().map(norm_u16).collect();
        while prefix_utf16.last() == Some(&(b'\\' as u16)) {
            prefix_utf16.pop();
        }
        if prefix_utf16.is_empty() {
            return None;
        }
        prefix_utf16.push(b'\\' as u16);
        Some(Self { prefix_utf16 })
    }

    /// Classifies `wide_path` against this save folder with **zero heap allocations**.
    ///
    /// Returns `None` if the path is outside `save_dir`, refers to the folder itself, or ends
    /// with a FableExt co-save / temporary suffix (`.fablex`, `.fablex.pending`, `.fablex.bak.N`, `.tmp`, etc.).
    #[must_use]
    pub fn classify_wide(&self, wide_path: &[u16], is_write: bool) -> Option<SaveFileEventKind> {
        let path = strip_win32_device_prefix(wide_path);
        if path.len() <= self.prefix_utf16.len() {
            return None;
        }
        for (&p, &expected) in path.iter().zip(self.prefix_utf16.iter()) {
            if norm_u16(p) != expected {
                return None;
            }
        }
        let remainder = &path[self.prefix_utf16.len()..];
        if remainder.is_empty() || remainder.iter().all(|&c| norm_u16(c) == b'\\' as u16) {
            return None;
        }
        if is_rolling_backup_wide(remainder) {
            return None;
        }
        for &ignored in IGNORED_SUFFIXES {
            if ends_with_ascii_ci_wide(remainder, ignored) {
                return None;
            }
        }
        Some(if is_write {
            SaveFileEventKind::Write
        } else {
            SaveFileEventKind::Read
        })
    }
}

#[derive(Clone, Copy)]
struct SaveWatchSlot {
    kind: SaveFileEventKind,
    len: usize,
    buf: [u16; SAVE_WATCH_MAX_UTF16],
}

impl Default for SaveWatchSlot {
    fn default() -> Self {
        Self {
            kind: SaveFileEventKind::Read,
            len: 0,
            buf: [0u16; SAVE_WATCH_MAX_UTF16],
        }
    }
}

struct SaveWatchRing {
    slots: [SaveWatchSlot; SAVE_WATCH_RING_CAP],
    head: usize,
    count: usize,
}

impl SaveWatchRing {
    const fn new() -> Self {
        Self {
            slots: [SaveWatchSlot {
                kind: SaveFileEventKind::Read,
                len: 0,
                buf: [0u16; SAVE_WATCH_MAX_UTF16],
            }; SAVE_WATCH_RING_CAP],
            head: 0,
            count: 0,
        }
    }

    fn push(&mut self, kind: SaveFileEventKind, wide: &[u16]) {
        if wide.is_empty() || wide.len() > SAVE_WATCH_MAX_UTF16 {
            return;
        }
        // Coalesce back-to-back identical events without allocating.
        if self.count > 0 {
            let last_idx = (self.head + self.count - 1) % SAVE_WATCH_RING_CAP;
            let last = &self.slots[last_idx];
            if last.kind == kind && last.len == wide.len() && &last.buf[..last.len] == wide {
                return;
            }
        }
        let idx = if self.count < SAVE_WATCH_RING_CAP {
            let i = (self.head + self.count) % SAVE_WATCH_RING_CAP;
            self.count += 1;
            i
        } else {
            let i = self.head;
            self.head = (self.head + 1) % SAVE_WATCH_RING_CAP;
            i
        };
        let slot = &mut self.slots[idx];
        slot.kind = kind;
        slot.len = wide.len();
        slot.buf[..wide.len()].copy_from_slice(wide);
    }
}

/// Zero-allocation Level 0 save-folder observer driven from `CreateFileW` / `RedirectPolicy`.
pub struct SaveDirObserver {
    enabled: AtomicBool,
    matcher: RwLock<Option<SaveDirMatcher>>,
    ring: Mutex<SaveWatchRing>,
}

impl fmt::Debug for SaveDirObserver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SaveDirObserver")
            .field("enabled", &self.enabled.load(Ordering::Acquire))
            .finish()
    }
}

impl Default for SaveDirObserver {
    fn default() -> Self {
        Self::new()
    }
}

impl SaveDirObserver {
    /// Creates a disabled observer with an empty pre-allocated ring.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            enabled: AtomicBool::new(false),
            matcher: RwLock::new(None),
            ring: Mutex::new(SaveWatchRing::new()),
        }
    }

    /// Configures `[lifecycle] save_dir` (called off the hook path at boot or test setup).
    pub fn set_save_dir(&self, dir: Option<&Path>) {
        let next = dir.and_then(SaveDirMatcher::new);
        let is_some = next.is_some();
        *self.matcher.write().unwrap_or_else(|e| e.into_inner()) = next;
        self.enabled.store(is_some, Ordering::Release);
        if !is_some {
            let mut ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
            ring.head = 0;
            ring.count = 0;
        }
    }

    /// Returns `true` when a save directory is configured.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    /// Classifies and records a raw UTF-16 open path with **zero heap allocations** and without
    /// ever blocking the caller (`try_read` / `try_lock`).
    pub fn observe_wide(&self, wide_path: &[u16], is_write: bool) -> Option<SaveFileEventKind> {
        if !self.enabled.load(Ordering::Acquire) {
            return None;
        }
        let guard = self.matcher.try_read().ok()?;
        let matcher = guard.as_ref()?;
        let kind = matcher.classify_wide(wide_path, is_write)?;
        let clean = strip_win32_device_prefix(wide_path);
        if let Ok(mut ring) = self.ring.try_lock() {
            ring.push(kind, clean);
        }
        Some(kind)
    }

    /// Convenience helper encoding `path` on the stack (zero heap allocation up to 512 UTF-16
    /// units) and forwarding to [`Self::observe_wide`].
    pub fn observe_path(&self, path: &Path, is_write: bool) -> Option<SaveFileEventKind> {
        if !self.enabled.load(Ordering::Acquire) {
            return None;
        }
        let s = path.to_str()?;
        let mut stack_buf = [0u16; SAVE_WATCH_MAX_UTF16];
        let mut len = 0usize;
        for unit in s.encode_utf16() {
            if len >= SAVE_WATCH_MAX_UTF16 {
                return None;
            }
            stack_buf[len] = unit;
            len += 1;
        }
        self.observe_wide(&stack_buf[..len], is_write)
    }

    /// Drains all observed save-folder opens in FIFO order (call from the frame thread, never
    /// from inside a file hook).
    #[must_use]
    pub fn drain_events(&self) -> Vec<(SaveFileEventKind, PathBuf)> {
        if !self.enabled.load(Ordering::Acquire) {
            return Vec::new();
        }
        let mut ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::with_capacity(ring.count);
        for i in 0..ring.count {
            let idx = (ring.head + i) % SAVE_WATCH_RING_CAP;
            let slot = &ring.slots[idx];
            let s = String::from_utf16_lossy(&slot.buf[..slot.len]);
            out.push((slot.kind, PathBuf::from(s)));
        }
        ring.head = 0;
        ring.count = 0;
        out
    }
}

static LEVEL0_SAVE_OBSERVER: OnceLock<SaveDirObserver> = OnceLock::new();

/// Process-wide Level 0 [`SaveDirObserver`] shared between file hooks and the stage runtime.
#[must_use]
pub fn level0_save_observer() -> &'static SaveDirObserver {
    LEVEL0_SAVE_OBSERVER.get_or_init(SaveDirObserver::new)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex as StdMutex;

    use super::*;

    #[test]
    fn save_boundary_runs_before_and_after_in_priority_order_and_guards_reentrancy() {
        let bus = SaveBoundary::new();
        let log: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));

        let l1 = Arc::clone(&log);
        let h1 = bus.on_before_save(
            10,
            Arc::new(move |ctx| {
                l1.lock()
                    .unwrap()
                    .push(format!("before:10:{}", ctx.sequence));
            }),
        );
        let l2 = Arc::clone(&log);
        let h2 = bus.on_before_save(
            0,
            Arc::new(move |ctx| {
                l2.lock()
                    .unwrap()
                    .push(format!("before:0:{}", ctx.sequence));
            }),
        );
        let l3 = Arc::clone(&log);
        let h3 = bus.on_after_save(
            0,
            Arc::new(move |ctx| {
                l3.lock()
                    .unwrap()
                    .push(format!("after:{}:{}", ctx.before.sequence, ctx.succeeded));
            }),
        );

        {
            let guard = bus
                .enter_save(SaveKind::Manual, Some(PathBuf::from("slot1.sav")))
                .expect("outer boundary enters");
            assert!(bus.in_save());
            // Nested entry on the same thread is refused.
            assert!(bus.enter_save(SaveKind::Auto, None).is_none());
            guard.finish(true);
        }
        assert!(!bus.in_save());
        assert_eq!(bus.completed_count(), 1);

        // Dropping without finish reports succeeded = false.
        {
            let _guard = bus.enter_save(SaveKind::Quick, None).unwrap();
        }
        assert_eq!(bus.completed_count(), 2);

        assert_eq!(
            *log.lock().unwrap(),
            vec![
                "before:0:1",
                "before:10:1",
                "after:1:true",
                "before:0:2",
                "before:10:2",
                "after:2:false",
            ]
        );
        assert!(bus.unregister_before_save(h1));
        assert!(bus.unregister_before_save(h2));
        assert!(bus.unregister_after_save(h3));
    }

    #[test]
    fn level0_save_dir_classifier_matches_saves_and_ignores_sidecars() {
        let obs = SaveDirObserver::new();
        obs.set_save_dir(Some(Path::new(r"C:\Users\Hero\Saves")));

        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        assert_eq!(
            obs.observe_wide(&w(r"\\?\c:/users/hero/saves/slot1.sav"), true),
            Some(SaveFileEventKind::Write)
        );
        assert_eq!(
            obs.observe_wide(&w(r"C:\Users\Hero\Saves\slot1.fablex"), true),
            None
        );
        assert_eq!(
            obs.observe_wide(&w(r"C:\Users\Hero\Saves\slot1.fablex.pending"), true),
            None
        );
        for suffix in [
            "FABLEX.PENDING.UNREAD",
            "recovery.fablex.unread",
            "fablex.corrupt",
            "tmp",
        ] {
            let path = w(&format!(r"C:\Users\Hero\Saves\slot1.{suffix}"));
            assert_eq!(obs.observe_wide(&path, true), None);
            assert_eq!(obs.observe_wide(&path, false), None);
        }
        assert_eq!(
            obs.observe_wide(&w(r"C:\Users\Hero\Other\slot1.sav"), true),
            None
        );
        assert_eq!(
            obs.observe_wide(&w(r"C:\Users\Hero\Saves\slot2.sav"), false),
            Some(SaveFileEventKind::Read)
        );

        let drained = obs.drain_events();
        assert_eq!(drained.len(), 2);
        assert_eq!(drained[0].0, SaveFileEventKind::Write);
        assert!(drained[0].1.to_string_lossy().ends_with("slot1.sav"));
        assert_eq!(drained[1].0, SaveFileEventKind::Read);
        assert!(drained[1].1.to_string_lossy().ends_with("slot2.sav"));
    }
}
