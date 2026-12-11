//! Writes to actors that are not loaded, replayed at their next `actor.model_ready`.
//!
//! A registry write to an actor that is not loaded (by persistent ID) is recorded here. When
//! the actor's model is next ready, the core drains its writes in the order they were made and
//! applies them. The body, morph and attachment registries all use this one store.

use std::collections::BTreeMap;

use fablex_bridge_api::PersistentActorId;

/// Pending writes keyed by persistent actor ID, oldest first per actor.
#[derive(Debug, Clone)]
pub struct PendingActorWrites<T> {
    by_actor: BTreeMap<PersistentActorId, Vec<T>>,
    limit_per_actor: usize,
}

impl<T> Default for PendingActorWrites<T> {
    fn default() -> Self {
        Self::new(64)
    }
}

impl<T> PendingActorWrites<T> {
    /// A store keeping at most `limit_per_actor` writes per actor (the oldest are dropped).
    #[must_use]
    pub fn new(limit_per_actor: usize) -> Self {
        Self {
            by_actor: BTreeMap::new(),
            limit_per_actor: limit_per_actor.max(1),
        }
    }

    /// Records a write. Returns `true` if an older write had to be dropped to make room.
    pub fn push(&mut self, actor: PersistentActorId, write: T) -> bool {
        let list = self.by_actor.entry(actor).or_default();
        list.push(write);
        if list.len() > self.limit_per_actor {
            list.remove(0);
            true
        } else {
            false
        }
    }

    /// Removes and returns every write for `actor`, oldest first.
    pub fn take(&mut self, actor: PersistentActorId) -> Vec<T> {
        self.by_actor.remove(&actor).unwrap_or_default()
    }

    /// Drops writes for `actor` that `keep` rejects.
    pub fn retain(&mut self, actor: PersistentActorId, keep: impl FnMut(&T) -> bool) {
        if let Some(list) = self.by_actor.get_mut(&actor) {
            list.retain(keep);
            if list.is_empty() {
                self.by_actor.remove(&actor);
            }
        }
    }

    /// Number of writes waiting for `actor`.
    #[must_use]
    pub fn pending_for(&self, actor: PersistentActorId) -> usize {
        self.by_actor.get(&actor).map_or(0, Vec::len)
    }

    /// Total writes waiting.
    #[must_use]
    pub fn len(&self) -> usize {
        self.by_actor.values().map(Vec::len).sum()
    }

    /// `true` when nothing waits.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_actor.is_empty()
    }

    /// Forgets everything (a save was loaded).
    pub fn clear(&mut self) {
        self.by_actor.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replays_in_order_and_caps() {
        let mut p = PendingActorWrites::new(2);
        let a = PersistentActorId(1);
        assert!(!p.push(a, 1));
        assert!(!p.push(a, 2));
        assert!(p.push(a, 3));
        assert_eq!(p.take(a), vec![2, 3]);
        assert!(p.is_empty());
    }
}
