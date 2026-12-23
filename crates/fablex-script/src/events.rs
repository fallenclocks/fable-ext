//! Typed JSON-serializable cross-VM event bus (`fablex.events`) with
//! recursion depth bounding and per-mod atomic unsubscribe.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use fablex_bridge_api::ModSide;
use serde_json::Value as JsonValue;

/// Maximum permitted nested `fablex.events.emit` recursion depth across VMs.
pub const MAX_EVENT_DISPATCH_DEPTH: usize = 16;

/// Sent just before the game closes, for mods that have a file to write or other work to finish.
/// Payload: `{}`.
pub const GAME_CLOSING_TOPIC: &str = "fablex.game.closing";

/// `fablex.*` topics that mods send. Quest files run on the first; the test mods use the others.
const MOD_FABLEX_TOPICS: [&str; 3] = ["fablex.quest.event", "fablex.bench.", "fablex.selftest."];

/// `true` for a topic that only the game and FableExt send, so that a mod can trust what it says.
#[must_use]
pub fn is_reserved_topic(topic: &str) -> bool {
    if topic.starts_with(fablex_bridge_api::ACTOR_TOPIC_PREFIX)
        || topic == crate::mod_config::CONFIG_CHANGED_TOPIC
        || topic == crate::gameplay::TIME_SKIPPED_TOPIC
    {
        return true;
    }
    topic.starts_with("fablex.")
        && !MOD_FABLEX_TOPICS
            .iter()
            .any(|open| topic == *open || (open.ends_with('.') && topic.starts_with(open)))
}

/// Thread-safe event handler invoked when a matching topic is emitted.
///
/// The handler receives `(topic, payload)` across a strictly JSON-serialized boundary
/// so Lua tables, userdata, functions, or metatables never leak between isolated mod VMs.
pub type EventHandlerFn = Arc<dyn Fn(&str, &JsonValue) + Send + Sync>;

#[derive(Clone)]
struct Subscription {
    id: u64,
    mod_id: Arc<str>,
    side: ModSide,
    handler: EventHandlerFn,
    /// Actor filter; filtered subscriptions only receive [`EventBus::emit_actor`].
    filter: Option<Arc<ActorFilter>>,
}

/// Native filter on an actor event subscription, checked against the actor before any payload
/// is built. Every non-empty list must match.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActorFilter {
    /// The actor's template is one of these.
    pub templates: Vec<String>,
    /// The actor has at least one of these tags.
    pub tags_any: Vec<String>,
    /// The actor has every one of these tags.
    pub tags_all: Vec<String>,
}

impl ActorFilter {
    /// `true` when the filter has no condition (it matches every actor).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.templates.is_empty() && self.tags_any.is_empty() && self.tags_all.is_empty()
    }

    /// `true` when `subject` passes the filter.
    #[must_use]
    pub fn matches(&self, subject: &dyn ActorSubject) -> bool {
        (self.templates.is_empty() || self.templates.iter().any(|t| t == subject.template()))
            && (self.tags_any.is_empty() || self.tags_any.iter().any(|t| subject.has_tag(t)))
            && self.tags_all.iter().all(|t| subject.has_tag(t))
    }
}

/// The actor an actor event is about, as filters see it.
pub trait ActorSubject {
    /// Template ID.
    fn template(&self) -> &str;
    /// `true` when the actor carries `tag`.
    fn has_tag(&self, tag: &str) -> bool;
}

/// Subscribers of one topic. Shared behind an `Arc`, so sending an event takes one
/// reference count instead of copying every subscription; changes copy only that topic.
type SubList = Arc<Vec<Subscription>>;

/// Cross-VM typed event bus backing `fablex.events`.
#[derive(Default)]
pub struct EventBus {
    next_id: AtomicU64,
    subs_by_topic: RwLock<BTreeMap<String, SubList>>,
    actor_payloads_built: AtomicU64,
    tap: RwLock<Option<EventHandlerFn>>,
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
            actor_payloads_built: AtomicU64::new(0),
            tap: RwLock::new(None),
        }
    }

    /// Installs or clears an observer invoked for every emitted `(topic, payload)` (`F-77`).
    pub fn set_tap(&self, tap: Option<EventHandlerFn>) {
        *self.tap.write().unwrap_or_else(|e| e.into_inner()) = tap;
    }

    /// Subscribes `mod_id` to an actor topic with a native [`ActorFilter`]. The subscription
    /// only receives [`Self::emit_actor`] for actors that pass the filter.
    pub fn subscribe_filtered(
        &self,
        mod_id: impl Into<String>,
        topic: impl Into<String>,
        filter: ActorFilter,
        handler: EventHandlerFn,
    ) -> Result<u64, EventEmitError> {
        self.subscribe_inner(
            ModSide::Lua,
            mod_id.into(),
            topic.into(),
            handler,
            Some(Arc::new(filter)),
        )
    }

    /// Sends an actor event. Filters are checked against `subject` first; the payload is built
    /// once, and only if at least one subscriber matches, then shared by all of them.
    ///
    /// Returns the number of subscribers invoked.
    pub fn emit_actor(
        &self,
        topic: &str,
        subject: &dyn ActorSubject,
        payload: impl FnOnce() -> JsonValue,
    ) -> Result<usize, EventEmitError> {
        self.emit_actor_when(topic, subject, payload, |_, _| true)
    }

    /// Gate matching subscriptions individually so a deferred actor notification
    /// can resume without replaying it to listeners that already received it.
    pub(crate) fn emit_actor_when(
        &self,
        topic: &str,
        subject: &dyn ActorSubject,
        payload: impl FnOnce() -> JsonValue,
        mut ready: impl FnMut(u64, &str) -> bool,
    ) -> Result<usize, EventEmitError> {
        if topic.trim().is_empty() {
            return Err(EventEmitError::EmptyTopic);
        }
        let _depth = DispatchDepthGuard::enter(topic)?;
        let Some(snapshot) = self
            .subs_by_topic
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(topic)
            .cloned()
        else {
            return Ok(0);
        };
        let mut built: Option<JsonValue> = None;
        let mut payload = Some(payload);
        let mut count = 0usize;
        for sub in snapshot.iter() {
            if sub.filter.as_ref().is_some_and(|f| !f.matches(subject))
                || !ready(sub.id, &sub.mod_id)
            {
                continue;
            }
            let p = built.get_or_insert_with(|| {
                self.actor_payloads_built.fetch_add(1, Ordering::Relaxed);
                (payload.take().expect("built once"))()
            });
            (sub.handler)(topic, p);
            count += 1;
        }
        Ok(count)
    }

    /// How many actor event payloads [`Self::emit_actor`] has built (one per event with at
    /// least one matching subscriber).
    #[must_use]
    pub fn actor_payloads_built(&self) -> u64 {
        self.actor_payloads_built.load(Ordering::Relaxed)
    }

    /// Subscribes the Lua side of `mod_id` to `topic`, returning a unique positive
    /// subscription ID.
    pub fn subscribe(
        &self,
        mod_id: impl Into<String>,
        topic: impl Into<String>,
        handler: EventHandlerFn,
    ) -> Result<u64, EventEmitError> {
        self.subscribe_from(ModSide::Lua, mod_id, topic, handler)
    }

    /// [`Self::subscribe`] on behalf of one part of the mod: [`Self::detach_side`] for the other
    /// part leaves this subscription in place.
    pub fn subscribe_from(
        &self,
        side: ModSide,
        mod_id: impl Into<String>,
        topic: impl Into<String>,
        handler: EventHandlerFn,
    ) -> Result<u64, EventEmitError> {
        self.subscribe_inner(side, mod_id.into(), topic.into(), handler, None)
    }

    fn subscribe_inner(
        &self,
        side: ModSide,
        mod_id: String,
        topic: String,
        handler: EventHandlerFn,
        filter: Option<Arc<ActorFilter>>,
    ) -> Result<u64, EventEmitError> {
        if topic.trim().is_empty() {
            return Err(EventEmitError::EmptyTopic);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let sub = Subscription {
            id,
            mod_id: Arc::from(mod_id),
            side,
            handler,
            filter,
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

    /// Removes the subscriptions that one part of `mod_id` made (used for quarantine,
    /// hot-reload, rollback).
    pub fn detach_side(&self, mod_id: &str, side: ModSide) -> usize {
        let mut guard = self
            .subs_by_topic
            .write()
            .unwrap_or_else(|e| e.into_inner());
        remove_where(&mut guard, |s| s.side == side && &*s.mod_id == mod_id)
    }

    /// Removes all subscriptions owned by `mod_id`, whichever part of the mod made them.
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
        if let Some(tap) = self.tap.read().unwrap_or_else(|e| e.into_inner()).clone() {
            tap(topic, payload);
        }
        // Handlers run without the lock held (they may subscribe or emit); the `Arc`
        // keeps these snapshots alive even if the topic changes meanwhile.
        let (exact, wildcard) = {
            let guard = self.subs_by_topic.read().unwrap_or_else(|e| e.into_inner());
            let exact = guard.get(topic).cloned();
            let wildcard = if topic != "*" {
                guard.get("*").cloned()
            } else {
                None
            };
            (exact, wildcard)
        };
        let mut count = 0usize;
        // Filtered subscriptions are for actor events only; they never get plain emits.
        if let Some(snapshot) = exact {
            for sub in snapshot.iter().filter(|s| s.filter.is_none()) {
                (sub.handler)(topic, payload);
                count += 1;
            }
        }
        if let Some(snapshot) = wildcard {
            for sub in snapshot.iter().filter(|s| s.filter.is_none()) {
                (sub.handler)(topic, payload);
                count += 1;
            }
        }
        Ok(count)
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
