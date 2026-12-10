//! Lock-free `ArcSwap`-backed static hook callback multiplexer.
//!
//! Inline hooks stay permanently bound into the multiplexer and never unpatch live
//! machine code at runtime; quarantine, rollback, and Lua hot-reload swap dispatch
//! tables atomically via [`arc_swap::ArcSwap`].

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use arc_swap::ArcSwap;
use fablex_bridge_api::{CallbackFn, CallbackHandle, HookContext, HookControl, HookPoint};

#[derive(Clone)]
struct MultiplexerEntry {
    handle: CallbackHandle,
    mod_id: Arc<str>,
    priority: i32,
    seq: u64,
    callback: CallbackFn,
}

/// Each hook point's callbacks sit behind their own `Arc`, so a change copies only the
/// small outer map and the one list it touches, not every callback of every hook point.
type HookList = Arc<Vec<MultiplexerEntry>>;
type DispatchTable = BTreeMap<HookPoint, HookList>;

/// Inserts `entry` into a list kept sorted by `(priority, seq)`.
fn insert_sorted(list: &mut Vec<MultiplexerEntry>, entry: MultiplexerEntry) {
    let key = (entry.priority, entry.seq);
    let at = list.partition_point(|e| (e.priority, e.seq) <= key);
    list.insert(at, entry);
}

/// Lock-free priority-ordered hook dispatcher backed by [`arc_swap::ArcSwap`].
///
/// Readers invoke [`Self::dispatch`] without acquiring any mutex; writers mutate the
/// immutable dispatch snapshot atomically via `rcu` for safe quarantine, hot-reload,
/// and transactional rollback.
pub struct CallbackMultiplexer {
    next_id: AtomicU64,
    table: ArcSwap<DispatchTable>,
}

impl Default for CallbackMultiplexer {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for CallbackMultiplexer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let guard = self.table.load();
        f.debug_struct("CallbackMultiplexer")
            .field("hook_points", &guard.len())
            .field("total_callbacks", &self.total_count())
            .finish()
    }
}

impl CallbackMultiplexer {
    /// Creates an empty lock-free [`CallbackMultiplexer`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            table: ArcSwap::from_pointee(BTreeMap::new()),
        }
    }

    /// Registers a priority-ordered callback owned by `mod_id` on `hook_point`.
    ///
    /// Lower `priority` runs earlier; equal priorities tie-break strictly in FIFO
    /// registration sequence order.
    #[must_use]
    pub fn register(
        &self,
        mod_id: impl Into<String>,
        hook_point: HookPoint,
        priority: i32,
        callback: CallbackFn,
    ) -> CallbackHandle {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        let handle = CallbackHandle(seq);
        let entry = MultiplexerEntry {
            handle,
            mod_id: Arc::from(mod_id.into()),
            priority,
            seq,
            callback,
        };

        self.table.rcu(|current| {
            let mut next = (**current).clone();
            let mut list: Vec<MultiplexerEntry> = next
                .get(&hook_point)
                .map(|l| l.as_ref().clone())
                .unwrap_or_default();
            insert_sorted(&mut list, entry.clone());
            next.insert(hook_point.clone(), Arc::new(list));
            next
        });

        handle
    }

    /// Dispatches `hook_point` wait-free across the current [`ArcSwap`] snapshot.
    pub fn dispatch(&self, hook_point: &HookPoint, ctx: &mut HookContext) -> HookControl {
        let snapshot = self.table.load();
        let Some(entries) = snapshot.get(hook_point) else {
            return HookControl::Continue;
        };
        for entry in entries.iter() {
            match (entry.callback)(ctx) {
                HookControl::Continue => {}
                HookControl::StopPropagation => return HookControl::StopPropagation,
                HookControl::Cancel => {
                    ctx.cancelled = true;
                    return HookControl::Cancel;
                }
            }
        }
        HookControl::Continue
    }

    /// Returns a copy of `table` without the entries matching `remove`, rebuilding only the
    /// lists that change, plus the number of entries removed.
    fn without(
        table: &DispatchTable,
        remove: impl Fn(&MultiplexerEntry) -> bool,
    ) -> (DispatchTable, usize) {
        let mut next = DispatchTable::new();
        let mut removed = 0usize;
        for (hp, list) in table {
            let hits = list.iter().filter(|e| remove(e)).count();
            if hits == 0 {
                next.insert(hp.clone(), Arc::clone(list));
                continue;
            }
            removed += hits;
            if hits < list.len() {
                let kept: Vec<MultiplexerEntry> =
                    list.iter().filter(|e| !remove(e)).cloned().collect();
                next.insert(hp.clone(), Arc::new(kept));
            }
        }
        (next, removed)
    }

    /// Atomically removes a single callback handle, returning `true` if found.
    pub fn detach_handle(&self, handle: CallbackHandle) -> bool {
        let mut removed = false;
        self.table.rcu(|current| {
            let (next, n) = Self::without(current, |e| e.handle == handle);
            removed = n > 0;
            next
        });
        removed
    }

    /// Atomically removes all callbacks belonging to `mod_id` across all hook points.
    ///
    /// Returns the number of detached callback entries.
    pub fn detach_mod(&self, mod_id: &str) -> usize {
        let mut removed_count = 0usize;
        self.table.rcu(|current| {
            let (next, n) = Self::without(current, |e| &*e.mod_id == mod_id);
            removed_count = n;
            next
        });
        removed_count
    }

    /// Atomically swaps all callbacks owned by `mod_id` with a fresh set of `(HookPoint, priority, CallbackFn)`.
    #[must_use]
    pub fn replace_mod_callbacks(
        &self,
        mod_id: &str,
        new_callbacks: Vec<(HookPoint, i32, CallbackFn)>,
    ) -> Vec<CallbackHandle> {
        let mod_owned: Arc<str> = Arc::from(mod_id);
        let assigned: Vec<(HookPoint, MultiplexerEntry)> = new_callbacks
            .into_iter()
            .map(|(hp, prio, cb)| {
                let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
                (
                    hp,
                    MultiplexerEntry {
                        handle: CallbackHandle(seq),
                        mod_id: Arc::clone(&mod_owned),
                        priority: prio,
                        seq,
                        callback: cb,
                    },
                )
            })
            .collect();

        let handles: Vec<CallbackHandle> = assigned.iter().map(|(_, e)| e.handle).collect();
        self.table.rcu(|current| {
            let (mut next, _) = Self::without(current, |e| e.mod_id == mod_owned);
            let mut grouped: BTreeMap<HookPoint, Vec<MultiplexerEntry>> = BTreeMap::new();
            for (hp, entry) in &assigned {
                grouped.entry(hp.clone()).or_default().push(entry.clone());
            }
            for (hp, entries) in grouped {
                let mut list: Vec<MultiplexerEntry> = next
                    .get(&hp)
                    .map(|l| l.as_ref().clone())
                    .unwrap_or_default();
                for entry in entries {
                    insert_sorted(&mut list, entry);
                }
                next.insert(hp, Arc::new(list));
            }
            next
        });

        handles
    }

    /// Returns the number of registered callbacks currently bound to `hook_point`.
    #[must_use]
    pub fn count_for(&self, hook_point: &HookPoint) -> usize {
        self.table.load().get(hook_point).map_or(0, |l| l.len())
    }

    /// Returns the total number of registered callbacks across all hook points.
    #[must_use]
    pub fn total_count(&self) -> usize {
        self.table.load().values().map(|l| l.len()).sum()
    }

    /// Returns a snapshot of registered `(mod_id, handle, priority)` tuples for `hook_point`.
    #[must_use]
    pub fn entries_for(&self, hook_point: &HookPoint) -> Vec<(String, CallbackHandle, i32)> {
        self.table
            .load()
            .get(hook_point)
            .map(|list| {
                list.iter()
                    .map(|e| (e.mod_id.to_string(), e.handle, e.priority))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Clears every callback from the multiplexer atomically.
    pub fn clear(&self) {
        self.table.store(Arc::new(BTreeMap::new()));
    }
}
