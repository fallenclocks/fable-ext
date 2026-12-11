//! Scriptable in-memory [`ActorWorld`] for tests and the CLI (`mock` feature).
//!
//! Tests drive it the way the game would: spawn, unload, load, equip, rebuild a model, die,
//! save and load a save. Each step queues the lifecycle events the game would raise.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::RwLock;

use serde::{Deserialize, Serialize};

use crate::actors::{
    ActorEvent, ActorEventKind, ActorFacts, ActorHandle, ActorWorld, AgeClass, EquippedItem,
};
use crate::error::BridgeResult;
use crate::types::PersistentActorId;
use crate::vpath::VPath;

/// Everything that describes one mock actor, loaded or not.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MockActorSpec {
    /// Persistent ID. `0` means "issue the next free one".
    #[serde(default)]
    pub id: PersistentActorId,
    /// Base template.
    pub template_id: String,
    /// Body type.
    #[serde(default)]
    pub body_type: String,
    /// Species.
    #[serde(default)]
    pub species: String,
    /// Faction.
    #[serde(default)]
    pub faction: String,
    /// Age class.
    #[serde(default)]
    pub age_class: AgeClass,
    /// Area.
    #[serde(default)]
    pub area: String,
    /// Equipped items by slot.
    #[serde(default)]
    pub equipment: BTreeMap<String, String>,
    /// Set by [`MockActorWorld::die`].
    #[serde(default)]
    pub dead: bool,
}

impl MockActorSpec {
    /// A spec with only a template.
    #[must_use]
    pub fn template(template_id: impl Into<String>) -> Self {
        Self {
            template_id: template_id.into(),
            ..Self::default()
        }
    }

    /// Sets the persistent ID.
    #[must_use]
    pub fn with_id(mut self, id: u64) -> Self {
        self.id = PersistentActorId(id);
        self
    }

    /// Sets the body type.
    #[must_use]
    pub fn body_type(mut self, v: impl Into<String>) -> Self {
        self.body_type = v.into();
        self
    }

    /// Sets the species.
    #[must_use]
    pub fn species(mut self, v: impl Into<String>) -> Self {
        self.species = v.into();
        self
    }

    /// Sets the faction.
    #[must_use]
    pub fn faction(mut self, v: impl Into<String>) -> Self {
        self.faction = v.into();
        self
    }

    /// Sets the age class.
    #[must_use]
    pub fn age_class(mut self, v: AgeClass) -> Self {
        self.age_class = v;
        self
    }

    /// Sets the area.
    #[must_use]
    pub fn area(mut self, v: impl Into<String>) -> Self {
        self.area = v.into();
        self
    }

    /// Equips `item_id` in `slot`.
    #[must_use]
    pub fn equip(mut self, slot: impl Into<String>, item_id: impl Into<String>) -> Self {
        self.equipment.insert(slot.into(), item_id.into());
        self
    }
}

/// A saved mock world ([`MockActorWorld::save`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MockWorldSave {
    /// Every actor in the world, loaded or not.
    pub actors: Vec<MockActorSpec>,
    /// Persistent IDs that were loaded when saved.
    pub loaded: Vec<PersistentActorId>,
    /// Next persistent ID to issue.
    pub next_id: u64,
}

#[derive(Default)]
struct Slot {
    generation: u32,
    actor: Option<PersistentActorId>,
}

#[derive(Default)]
struct State {
    /// Index 0 is never used; index 1 is the player's.
    slots: Vec<Slot>,
    /// Every actor in the world, loaded or not.
    actors: BTreeMap<PersistentActorId, MockActorSpec>,
    /// Loaded actors and their slot index.
    loaded: BTreeMap<PersistentActorId, u32>,
    events: Vec<ActorEvent>,
    next_id: u64,
    bodies: BTreeMap<PersistentActorId, VPath>,
    /// Morph weights the core sent, per actor (cleared by a model rebuild or unload, like a
    /// real engine resets them).
    morphs: BTreeMap<PersistentActorId, BTreeMap<String, f32>>,
    /// Number of `set_morph_weights` calls.
    morph_calls: u64,
    player: Option<PersistentActorId>,
    enumerate: bool,
}

impl State {
    fn handle_at(&self, index: u32) -> ActorHandle {
        ActorHandle::new(index, self.slots[index as usize].generation)
    }

    fn resolve(&self, handle: ActorHandle) -> Option<PersistentActorId> {
        let slot = self.slots.get(handle.index as usize)?;
        if handle.index == 0 || slot.generation != handle.generation {
            return None;
        }
        slot.actor
    }

    fn push(&mut self, kind: ActorEventKind, id: PersistentActorId) {
        let Some(&index) = self.loaded.get(&id) else {
            return;
        };
        let handle = self.handle_at(index);
        let template_id = self
            .actors
            .get(&id)
            .map(|a| a.template_id.clone())
            .unwrap_or_default();
        self.events.push(ActorEvent {
            kind,
            handle,
            id,
            template_id,
        });
    }

    fn free_index(&mut self) -> u32 {
        if self.slots.len() < 2 {
            self.slots.resize_with(2, Slot::default);
        }
        if let Some(i) = (2..self.slots.len()).find(|&i| self.slots[i].actor.is_none()) {
            return i as u32;
        }
        self.slots.push(Slot::default());
        (self.slots.len() - 1) as u32
    }

    fn place(&mut self, id: PersistentActorId, player: bool) -> ActorHandle {
        let index = if player {
            if self.slots.len() < 2 {
                self.slots.resize_with(2, Slot::default);
            }
            1
        } else {
            self.free_index()
        };
        self.slots[index as usize].actor = Some(id);
        self.loaded.insert(id, index);
        self.handle_at(index)
    }

    fn unload(&mut self, id: PersistentActorId) -> bool {
        if !self.loaded.contains_key(&id) {
            return false;
        }
        self.push(ActorEventKind::Unloaded, id);
        let index = self.loaded.remove(&id).unwrap_or_default() as usize;
        let slot = &mut self.slots[index];
        slot.actor = None;
        // The player keeps generation 0 so its raw handle stays 1.
        if index != 1 {
            slot.generation = slot.generation.wrapping_add(1);
        }
        self.bodies.remove(&id);
        self.morphs.remove(&id);
        true
    }

    fn issue(&mut self, mut spec: MockActorSpec) -> MockActorSpec {
        self.next_id = self.next_id.max(1);
        if !spec.id.is_valid() {
            while self.actors.contains_key(&PersistentActorId(self.next_id)) {
                self.next_id += 1;
            }
            spec.id = PersistentActorId(self.next_id);
            self.next_id += 1;
        }
        spec
    }
}

/// Scriptable in-memory [`ActorWorld`].
pub struct MockActorWorld {
    state: RwLock<State>,
}

impl Default for MockActorWorld {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for MockActorWorld {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = self.read();
        f.debug_struct("MockActorWorld")
            .field("actors", &s.actors.len())
            .field("loaded", &s.loaded.len())
            .field("queued_events", &s.events.len())
            .finish()
    }
}

impl MockActorWorld {
    /// An empty world that can enumerate its actors.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: RwLock::new(State {
                enumerate: true,
                next_id: 1,
                ..State::default()
            }),
        }
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, State> {
        self.state.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, State> {
        self.state.write().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether [`ActorWorld::live_actor_ids`] answers (`true` by default).
    pub fn set_can_enumerate(&self, on: bool) {
        self.write().enumerate = on;
    }

    /// Spawns and loads a new actor: `actor.spawned`, then `actor.model_ready`.
    pub fn spawn(&self, spec: MockActorSpec) -> ActorHandle {
        self.spawn_inner(spec, false)
    }

    /// Spawns the player at handle `1`. Replaces a loaded player.
    pub fn spawn_player(&self, spec: MockActorSpec) -> ActorHandle {
        self.spawn_inner(spec, true)
    }

    fn spawn_inner(&self, spec: MockActorSpec, player: bool) -> ActorHandle {
        let mut s = self.write();
        let spec = s.issue(spec);
        let id = spec.id;
        if player {
            if let Some(old) = s.player {
                s.unload(old);
            }
            s.player = Some(id);
        }
        s.unload(id);
        s.actors.insert(id, spec);
        let handle = s.place(id, player);
        s.push(ActorEventKind::Spawned, id);
        s.push(ActorEventKind::ModelReady, id);
        handle
    }

    /// Unloads a loaded actor (`actor.unloaded`). It stays in the world and can be loaded
    /// again with [`Self::load`]. Returns `false` for a stale handle.
    pub fn unload(&self, handle: ActorHandle) -> bool {
        let mut s = self.write();
        let Some(id) = s.resolve(handle) else {
            return false;
        };
        s.unload(id)
    }

    /// Loads an actor that is in the world but not loaded (`actor.model_ready`). Returns its
    /// new handle, or the current one if it is already loaded.
    pub fn load(&self, id: PersistentActorId) -> Option<ActorHandle> {
        let mut s = self.write();
        if let Some(&index) = s.loaded.get(&id) {
            return Some(s.handle_at(index));
        }
        s.actors.get(&id)?;
        let player = s.player == Some(id);
        let handle = s.place(id, player);
        s.push(ActorEventKind::ModelReady, id);
        Some(handle)
    }

    /// Removes an actor from the world entirely (unloading it first).
    pub fn despawn(&self, id: PersistentActorId) -> bool {
        let mut s = self.write();
        s.unload(id);
        if s.player == Some(id) {
            s.player = None;
        }
        s.actors.remove(&id).is_some()
    }

    /// Equips `item_id` in `slot` (`actor.equipment_changed`). The model is not rebuilt until
    /// [`Self::rebuild_model`].
    pub fn equip(&self, handle: ActorHandle, slot: &str, item_id: &str) -> bool {
        self.change_equipment(handle, slot, Some(item_id))
    }

    /// Empties `slot` (`actor.equipment_changed`).
    pub fn unequip(&self, handle: ActorHandle, slot: &str) -> bool {
        self.change_equipment(handle, slot, None)
    }

    fn change_equipment(&self, handle: ActorHandle, slot: &str, item: Option<&str>) -> bool {
        let mut s = self.write();
        let Some(id) = s.resolve(handle) else {
            return false;
        };
        if let Some(a) = s.actors.get_mut(&id) {
            match item {
                Some(item) => {
                    a.equipment.insert(slot.to_owned(), item.to_owned());
                }
                None => {
                    a.equipment.remove(slot);
                }
            }
        }
        s.push(ActorEventKind::EquipmentChanged, id);
        true
    }

    /// Rebuilds an actor's model (`actor.model_ready`).
    pub fn rebuild_model(&self, handle: ActorHandle) -> bool {
        let mut s = self.write();
        let Some(id) = s.resolve(handle) else {
            return false;
        };
        s.morphs.remove(&id);
        s.push(ActorEventKind::ModelReady, id);
        true
    }

    /// Kills an actor (`actor.died`).
    pub fn die(&self, handle: ActorHandle) -> bool {
        let mut s = self.write();
        let Some(id) = s.resolve(handle) else {
            return false;
        };
        if let Some(a) = s.actors.get_mut(&id) {
            a.dead = true;
        }
        s.push(ActorEventKind::Died, id);
        true
    }

    /// Changes a fact of a loaded actor without any event (tests use this to set up cases).
    pub fn edit(&self, handle: ActorHandle, f: impl FnOnce(&mut MockActorSpec)) -> bool {
        let mut s = self.write();
        let Some(id) = s.resolve(handle) else {
            return false;
        };
        if let Some(a) = s.actors.get_mut(&id) {
            let keep = a.id;
            f(a);
            a.id = keep;
        }
        true
    }

    /// Saves the world.
    #[must_use]
    pub fn save(&self) -> MockWorldSave {
        let s = self.read();
        MockWorldSave {
            actors: s.actors.values().cloned().collect(),
            loaded: s.loaded.keys().copied().collect(),
            next_id: s.next_id,
        }
    }

    /// Loads a saved world: every loaded actor unloads (`actor.unloaded`), then the saved
    /// loaded set loads again (`actor.model_ready`) with new handles.
    pub fn load_save(&self, save: &MockWorldSave) {
        let mut s = self.write();
        let loaded: Vec<PersistentActorId> = s.loaded.keys().copied().collect();
        for id in loaded {
            s.unload(id);
        }
        let player = s.player;
        s.actors = save.actors.iter().map(|a| (a.id, a.clone())).collect();
        s.next_id = save.next_id.max(1);
        s.player = player.filter(|p| s.actors.contains_key(p));
        for id in &save.loaded {
            if s.actors.contains_key(id) {
                let is_player = s.player == Some(*id);
                s.place(*id, is_player);
                s.push(ActorEventKind::ModelReady, *id);
            }
        }
    }

    /// Body the core pointed this actor at with [`ActorWorld::set_body_override`].
    #[must_use]
    pub fn body_override(&self, handle: ActorHandle) -> Option<VPath> {
        let s = self.read();
        let id = s.resolve(handle)?;
        s.bodies.get(&id).cloned()
    }

    /// Morph weights the core set on this actor with [`ActorWorld::set_morph_weights`] since
    /// its last model build.
    #[must_use]
    pub fn morph_weights(&self, handle: ActorHandle) -> BTreeMap<String, f32> {
        let s = self.read();
        s.resolve(handle)
            .and_then(|id| s.morphs.get(&id).cloned())
            .unwrap_or_default()
    }

    /// Number of [`ActorWorld::set_morph_weights`] calls so far.
    #[must_use]
    pub fn morph_calls(&self) -> u64 {
        self.read().morph_calls
    }

    /// Number of queued events not yet drained.
    #[must_use]
    pub fn queued_events(&self) -> usize {
        self.read().events.len()
    }
}

impl ActorWorld for MockActorWorld {
    fn facts(&self, handle: ActorHandle) -> Option<ActorFacts> {
        let s = self.read();
        let id = s.resolve(handle)?;
        let a = s.actors.get(&id)?;
        Some(ActorFacts {
            handle,
            id,
            template_id: a.template_id.clone(),
            body_type: a.body_type.clone(),
            species: a.species.clone(),
            faction: a.faction.clone(),
            age_class: a.age_class,
            area: a.area.clone(),
        })
    }

    fn loaded(&self) -> Vec<ActorHandle> {
        let s = self.read();
        let mut out: Vec<ActorHandle> = s.loaded.values().map(|&i| s.handle_at(i)).collect();
        out.sort();
        out
    }

    fn live_actor_ids(&self) -> Option<Vec<PersistentActorId>> {
        let s = self.read();
        s.enumerate.then(|| s.actors.keys().copied().collect())
    }

    fn equipment(&self, handle: ActorHandle) -> Option<Vec<EquippedItem>> {
        let s = self.read();
        let id = s.resolve(handle)?;
        Some(
            s.actors
                .get(&id)?
                .equipment
                .iter()
                .map(|(slot, item)| EquippedItem {
                    slot: slot.clone(),
                    item_id: item.clone(),
                })
                .collect(),
        )
    }

    fn handle_of(&self, id: PersistentActorId) -> Option<ActorHandle> {
        let s = self.read();
        s.loaded.get(&id).map(|&i| s.handle_at(i))
    }

    fn player(&self) -> Option<ActorHandle> {
        let s = self.read();
        let id = s.player?;
        s.loaded.get(&id).map(|&i| s.handle_at(i))
    }

    fn drain_events(&self, out: &mut Vec<ActorEvent>) {
        out.append(&mut self.write().events);
    }

    fn set_body_override(&self, handle: ActorHandle, vpath: Option<&VPath>) -> BridgeResult<()> {
        let mut s = self.write();
        let Some(id) = s.resolve(handle) else {
            return Err(crate::error::BridgeError::UnknownHandle {
                kind: "actor",
                handle: handle.to_raw(),
            });
        };
        match vpath {
            Some(v) => {
                s.bodies.insert(id, v.clone());
            }
            None => {
                s.bodies.remove(&id);
            }
        }
        Ok(())
    }

    fn set_morph_weights(
        &self,
        handle: ActorHandle,
        weights: &[(String, f32)],
    ) -> BridgeResult<()> {
        let mut s = self.write();
        let Some(id) = s.resolve(handle) else {
            return Err(crate::error::BridgeError::UnknownHandle {
                kind: "actor",
                handle: handle.to_raw(),
            });
        };
        s.morph_calls += 1;
        let entry = s.morphs.entry(id).or_default();
        for (channel, w) in weights {
            entry.insert(channel.clone(), *w);
        }
        Ok(())
    }
}
