//! Typed JSON-serializable cross-VM event bus (`fablex.events`) with
//! recursion depth bounding and per-mod atomic unsubscribe.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use serde_json::Value as JsonValue;

/// Maximum permitted nested `fablex.events.emit` recursion depth across VMs.
pub const MAX_EVENT_DISPATCH_DEPTH: usize = 16;

/// Thread-safe event handler invoked when a matching topic is emitted.
///
/// The handler receives `(topic, payload)` across a strictly JSON-serialized boundary
/// so Lua tables, userdata, functions, or metatables never leak between isolated mod VMs.
pub type EventHandlerFn = Arc<dyn Fn(&str, &JsonValue) + Send + Sync>;

#[derive(Clone)]
struct Subscription {
    id: u64,
    mod_id: Arc<str>,
    handler: EventHandlerFn,
}

/// Subscribers of one topic. Shared behind an `Arc`, so sending an event takes one
/// reference count instead of copying every subscription; changes copy only that topic.
type SubList = Arc<Vec<Subscription>>;

/// Cross-VM typed event bus backing `fablex.events`.
#[derive(Default)]
pub struct EventBus {
    next_id: AtomicU64,
    subs_by_topic: RwLock<BTreeMap<String, SubList>>,
}

impl fmt::Debug for EventBus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let guard = self.subs_by_topic.read().unwrap_or_else(|e| e.into_inner());
        let total: usize = guard.values().map(|l| l.len()).sum();
        f.debug_struct("EventBus")
            .field("topics", &guard.len())
            .field("subscriptions", &total)
            .finish()
    }
}

/// Error returned when [`EventBus::emit`] exceeds [`MAX_EVENT_DISPATCH_DEPTH`] or
/// encounters an invalid topic/payload.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EventEmitError {
    /// Event topic name was empty.
    #[error("event topic must not be empty")]
    EmptyTopic,
    /// Nested `emit` recursion exceeded [`MAX_EVENT_DISPATCH_DEPTH`].
    #[error("fablex.events recursion depth exceeded maximum ({max}) on topic '{topic}'")]
    RecursionLimitExceeded {
        /// Topic being emitted when recursion overflowed.
        topic: String,
        /// Configured recursion limit.
        max: usize,
    },
}

/// Removes matching subscriptions, copying only the topics that change. Returns the count.
fn remove_where(
    subs: &mut BTreeMap<String, SubList>,
    matches: impl Fn(&Subscription) -> bool,
) -> usize {
    let mut removed = 0usize;
    subs.retain(|_, list| {
        let hits = list.iter().filter(|s| matches(s)).count();
        if hits > 0 {
            removed += hits;
            Arc::make_mut(list).retain(|s| !matches(s));
        }
        !list.is_empty()
    });
    removed
}

thread_local! {
    static DISPATCH_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// Counts one level of nested event or interop dispatch on this thread.
pub(crate) struct DispatchDepthGuard;

impl DispatchDepthGuard {
    pub(crate) fn enter(topic: &str) -> Result<Self, EventEmitError> {
        DISPATCH_DEPTH.with(|cell| {
            let current = cell.get();
            if current >= MAX_EVENT_DISPATCH_DEPTH {
                return Err(EventEmitError::RecursionLimitExceeded {
                    topic: topic.to_owned(),
                    max: MAX_EVENT_DISPATCH_DEPTH,
                });
            }
            cell.set(current + 1);
            Ok(Self)
        })
    }
}

impl Drop for DispatchDepthGuard {
    fn drop(&mut self) {
        DISPATCH_DEPTH.with(|cell| {
            let cur = cell.get();
            cell.set(cur.saturating_sub(1));
        });
    }
}

impl EventBus {
    /// Creates an empty [`EventBus`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            subs_by_topic: RwLock::new(BTreeMap::new()),
        }
    }

    /// Subscribes `mod_id` to `topic`, returning a unique positive subscription ID.
    pub fn subscribe(
        &self,
        mod_id: impl Into<String>,
        topic: impl Into<String>,
        handler: EventHandlerFn,
    ) -> Result<u64, EventEmitError> {
        let topic = topic.into();
        if topic.trim().is_empty() {
            return Err(EventEmitError::EmptyTopic);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let sub = Subscription {
            id,
            mod_id: Arc::from(mod_id.into()),
            handler,
        };
        let mut guard = self
            .subs_by_topic
            .write()
            .unwrap_or_else(|e| e.into_inner());
        Arc::make_mut(guard.entry(topic).or_default()).push(sub);
        Ok(id)
    }

    /// Removes a single subscription owned by `mod_id` (if matched), returning `true` if removed.
    pub fn unsubscribe_for_mod(&self, mod_id: &str, sub_id: u64) -> bool {
        let mut guard = self
            .subs_by_topic
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let removed = remove_where(&mut guard, |s| s.id == sub_id && &*s.mod_id == mod_id);
        removed > 0
    }

    /// Removes a subscription unconditionally by `sub_id`, returning `true` if removed.
    pub fn unsubscribe(&self, sub_id: u64) -> bool {
        let mut guard = self
            .subs_by_topic
            .write()
            .unwrap_or_else(|e| e.into_inner());
        remove_where(&mut guard, |s| s.id == sub_id) > 0
    }

    /// Removes all subscriptions owned by `mod_id` (used for quarantine, hot-reload, rollback).
    pub fn detach_mod(&self, mod_id: &str) -> usize {
        let mut guard = self
            .subs_by_topic
            .write()
            .unwrap_or_else(|e| e.into_inner());
        remove_where(&mut guard, |s| &*s.mod_id == mod_id)
    }

    /// Dispatches `topic` with a cloned JSON payload across all subscribers without holding
    /// the subscription lock, enforcing [`MAX_EVENT_DISPATCH_DEPTH`].
    ///
    /// Returns the number of subscribers invoked.
    pub fn emit(&self, topic: &str, payload: &JsonValue) -> Result<usize, EventEmitError> {
        if topic.trim().is_empty() {
            return Err(EventEmitError::EmptyTopic);
        }
        let _depth = DispatchDepthGuard::enter(topic)?;
        // Handlers run without the lock held (they may subscribe or emit); the `Arc`
        // keeps this snapshot alive even if the topic changes meanwhile.
        let Some(snapshot) = self
            .subs_by_topic
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(topic)
            .cloned()
        else {
            return Ok(0);
        };
        for sub in snapshot.iter() {
            (sub.handler)(topic, payload);
        }
        Ok(snapshot.len())
    }

    /// Returns the active subscription count for `topic`.
    #[must_use]
    pub fn subscriber_count(&self, topic: &str) -> usize {
        let guard = self.subs_by_topic.read().unwrap_or_else(|e| e.into_inner());
        guard.get(topic).map_or(0, |l| l.len())
    }

    /// Returns the total active subscription count across all topics.
    #[must_use]
    pub fn total_subscriptions(&self) -> usize {
        let guard = self.subs_by_topic.read().unwrap_or_else(|e| e.into_inner());
        guard.values().map(|l| l.len()).sum()
    }
}
