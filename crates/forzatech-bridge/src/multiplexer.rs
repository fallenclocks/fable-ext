//! Lock-free `ArcSwap`-backed priority-ordered callback multiplexer for engine hooks.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use arc_swap::ArcSwap;
use fablex_bridge_api::CallbackHandle;

/// Entry stored inside [`HookMultiplexer`], ordered by ascending `(priority, seq)`.
#[derive(Clone)]
pub struct MultiplexedEntry<T> {
    /// Unique registration handle returned to the caller.
    pub handle: CallbackHandle,
    /// Load-order priority (lower runs first, higher runs later / last-writer-wins).
    pub priority: i32,
    /// Monotonic registration sequence used for FIFO tie-breaking.
    pub seq: u64,
    /// Cloned callback payload.
    pub callback: T,
}

impl<T> fmt::Debug for MultiplexedEntry<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MultiplexedEntry")
            .field("handle", &self.handle)
            .field("priority", &self.priority)
            .field("seq", &self.seq)
            .finish_non_exhaustive()
    }
}

/// Lock-free read-side hook chain using `arc_swap::ArcSwap` for hot-path dispatch.
pub struct HookMultiplexer<T: Clone + Send + Sync> {
    entries: ArcSwap<Vec<MultiplexedEntry<T>>>,
    next_id: AtomicU64,
    write_lock: Mutex<()>,
}

impl<T: Clone + Send + Sync> fmt::Debug for HookMultiplexer<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HookMultiplexer")
            .field("len", &self.len())
            .finish()
    }
}

impl<T: Clone + Send + Sync> Default for HookMultiplexer<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Clone + Send + Sync> HookMultiplexer<T> {
    /// Creates an empty lock-free hook multiplexer.
    #[must_use]
    pub fn new() -> Self {
        Self {
            entries: ArcSwap::from_pointee(Vec::new()),
            next_id: AtomicU64::new(1),
            write_lock: Mutex::new(()),
        }
    }

    /// Registers `callback` at `priority`, maintaining ascending `(priority, seq)` order.
    pub fn register(&self, priority: i32, callback: T) -> CallbackHandle {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        let handle = CallbackHandle(seq);
        self.register_with_handle(handle, priority, callback);
        handle
    }

    /// Registers `callback` with an externally allocated [`CallbackHandle`].
    pub fn register_with_handle(&self, handle: CallbackHandle, priority: i32, callback: T) {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        let current = self.entries.load();
        let mut next = (**current).clone();
        next.push(MultiplexedEntry {
            handle,
            priority,
            seq,
            callback,
        });
        next.sort_by_key(|entry| (entry.priority, entry.seq));
        self.entries.store(Arc::new(next));
    }

    /// Unregisters a previously registered callback handle, returning `true` if removed.
    pub fn unregister(&self, handle: CallbackHandle) -> bool {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let current = self.entries.load();
        if !current.iter().any(|e| e.handle == handle) {
            return false;
        }
        let next: Vec<MultiplexedEntry<T>> = current
            .iter()
            .filter(|e| e.handle != handle)
            .cloned()
            .collect();
        self.entries.store(Arc::new(next));
        true
    }

    /// Returns a lock-free snapshot of the ordered callback chain.
    #[must_use]
    pub fn snapshot(&self) -> Arc<Vec<MultiplexedEntry<T>>> {
        self.entries.load_full()
    }

    /// Returns the number of registered callbacks.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.load().len()
    }

    /// Returns `true` when zero callbacks are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.load().is_empty()
    }
}
