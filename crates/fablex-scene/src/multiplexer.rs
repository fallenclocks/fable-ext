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
    mod_id: String,
    priority: i32,
    seq: u64,
    callback: CallbackFn,
}

type DispatchTable = BTreeMap<HookPoint, Vec<MultiplexerEntry>>;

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
        let mod_id = mod_id.into();
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        let handle = CallbackHandle(seq);
        let entry = MultiplexerEntry {
            handle,
            mod_id,
            priority,
            seq,
            callback,
        };

        self.table.rcu(|current| {
            let mut next = (**current).clone();
            let list = next.entry(hook_point.clone()).or_default();
            list.push(entry.clone());
            list.sort_by_key(|e| (e.priority, e.seq));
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
        for entry in entries {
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

    /// Atomically removes a single callback handle, returning `true` if found.
    pub fn detach_handle(&self, handle: CallbackHandle) -> bool {
        let mut removed = false;
        self.table.rcu(|current| {
            let mut next = (**current).clone();
            removed = false;
            next.retain(|_, list| {
                let before = list.len();
                list.retain(|e| e.handle != handle);
                if list.len() != before {
                    removed = true;
                }
                !list.is_empty()
            });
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
            let mut next = (**current).clone();
            removed_count = 0;
            next.retain(|_, list| {
                let before = list.len();
                list.retain(|e| e.mod_id != mod_id);
                removed_count += before - list.len();
                !list.is_empty()
            });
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
        let mod_owned = mod_id.to_owned();
        let assigned: Vec<(HookPoint, MultiplexerEntry)> = new_callbacks
            .into_iter()
            .map(|(hp, prio, cb)| {
                let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
                (
                    hp,
                    MultiplexerEntry {
                        handle: CallbackHandle(seq),
                        mod_id: mod_owned.clone(),
                        priority: prio,
                        seq,
                        callback: cb,
                    },
                )
            })
            .collect();

        let handles: Vec<CallbackHandle> = assigned.iter().map(|(_, e)| e.handle).collect();
        self.table.rcu(|current| {
            let mut next = (**current).clone();
            next.retain(|_, list| {
                list.retain(|e| e.mod_id != mod_owned);
                !list.is_empty()
            });
            for (hp, entry) in &assigned {
                let list = next.entry(hp.clone()).or_default();
                list.push(entry.clone());
                list.sort_by_key(|e| (e.priority, e.seq));
            }
            next
        });

        handles
    }

    /// Returns the number of registered callbacks currently bound to `hook_point`.
    #[must_use]
    pub fn count_for(&self, hook_point: &HookPoint) -> usize {
        self.table.load().get(hook_point).map_or(0, Vec::len)
    }

    /// Returns the total number of registered callbacks across all hook points.
    #[must_use]
    pub fn total_count(&self) -> usize {
        self.table.load().values().map(Vec::len).sum()
    }

    /// Returns a snapshot of registered `(mod_id, handle, priority)` tuples for `hook_point`.
    #[must_use]
    pub fn entries_for(&self, hook_point: &HookPoint) -> Vec<(String, CallbackHandle, i32)> {
        self.table
            .load()
            .get(hook_point)
            .map(|list| {
                list.iter()
                    .map(|e| (e.mod_id.clone(), e.handle, e.priority))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Clears every callback from the multiplexer atomically.
    pub fn clear(&self) {
        self.table.store(Arc::new(BTreeMap::new()));
    }
}
