//! Morph channels at runtime: every mod's values per actor, smooth transitions, per-actor
//! saves and the budgeted queue that sends composed weights to the engine.
//!
//! [`MorphHost`] is shared by the Lua bindings (`fablex.morphs`) and native plugins
//! (`morph_set` and friends in the host API), so a Lua mod and a native plugin writing the
//! same channel compose like two Lua mods.
//!
//! - Values live in memory per [`PersistentActorId`], so a write to an actor that is not loaded
//!   is kept and applied when its model is ready.
//! - Saved values go to each mod's per-actor co-save under [`MORPH_SLUG`] as
//!   `{ "<channel>": target }`. They are read back the first time an actor is touched in a
//!   session. Transitions are not saved: a loaded save shows the target at once.
//! - [`MorphHost::tick`] advances transitions, then sends changed actors to
//!   [`ActorWorld::set_morph_weights`], at most `actors_per_frame` per frame, only changes over
//!   [`fablex_character::morphs::APPLY_EPSILON`], player first. Nothing is sent until the
//!   engine reports the `morphs.apply` capability.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, RwLock};

use fablex_bridge_api::{ActorHandle, ActorWorld, EngineBridge, PersistentActorId};
use fablex_character::morphs::diff_for_apply;
use fablex_character::{ActorMorphs, MorphRegistry, MORPH_SLUG};
pub use fablex_character::{MorphCurve, MorphWrite};
use fablex_sdk::CoSaveStore;
use serde_json::{json, Value as JsonValue};

/// Capability the engine reports once morph weights reach actors in game.
pub const MORPHS_CAPABILITY: &str = "morphs.apply";

/// Default number of actors whose weights are sent per frame.
pub const DEFAULT_ACTORS_PER_FRAME: usize = 32;

/// What happened to a write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MorphStatus {
    /// The actor is loaded and the engine side is live: it shows from the next frame.
    Applied,
    /// The actor is not loaded: the value is kept and applied when its model is ready.
    Pending,
    /// The engine side is not live on this build (`morphs.apply` absent): the value is kept
    /// and saved, and shows once it is.
    NotAppliedYet,
}

impl MorphStatus {
    /// The status as scripts see it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Pending => "pending",
            Self::NotAppliedYet => "not_applied_yet",
        }
    }
}

/// Why a morph call was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MorphError {
    /// No installed mod declares the channel (`FX-E602`).
    #[error("FX-E602: unknown morph channel '{0}' (no installed mod declares it in character/morphs.json)")]
    UnknownChannel(String),
    /// A number or option is out of range.
    #[error("{0}")]
    Invalid(String),
    /// The actor is on the player's character exclusion list (`FX-I613`).
    #[error("FX-I613: actor {id} is on the user's exclusion list ({why})")]
    Excluded {
        /// The actor.
        id: PersistentActorId,
        /// Which list entry matched.
        why: String,
    },
    /// The co-save refused the write (for example the per-actor size limit).
    #[error("could not save the morph value: {0}")]
    Save(String),
}

/// Counters for tests and `perf`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MorphStats {
    /// Actors with any morph state in memory.
    pub actors: usize,
    /// Actors waiting to be sent to the engine.
    pub queued: usize,
    /// `set_morph_weights` calls made.
    pub engine_calls: u64,
    /// Channel values sent.
    pub values_sent: u64,
}

#[derive(Default)]
struct ActorEntry {
    morphs: ActorMorphs,
    /// Body package `shape_defaults` for declared channels, and the package that set them.
    base: BTreeMap<String, f32>,
    base_package: Option<String>,
    /// What the engine was last sent since the actor's model was built.
    last_applied: BTreeMap<String, f32>,
}

#[derive(Default)]
struct State {
    actors: HashMap<PersistentActorId, ActorEntry>,
    /// Loaded actors on the player's exclusion list, and the entry that matched: no morph
    /// reaches them.
    excluded: HashMap<PersistentActorId, String>,
    /// Actors whose saved values were read this session.
    hydrated: HashSet<PersistentActorId>,
    queue: VecDeque<PersistentActorId>,
    queued: HashSet<PersistentActorId>,
    stats: MorphStats,
}

impl State {
    fn enqueue(&mut self, id: PersistentActorId, front: bool) {
        if self.queued.insert(id) {
            if front {
                self.queue.push_front(id);
            } else {
                self.queue.push_back(id);
            }
        }
    }
}

/// Morph channel runtime shared by Lua and native plugins.
pub struct MorphHost {
    bridge: Arc<dyn EngineBridge>,
    cosave: Arc<Mutex<CoSaveStore>>,
    registry: RwLock<Arc<MorphRegistry>>,
    load_order: RwLock<Vec<String>>,
    actors_per_frame: std::sync::atomic::AtomicUsize,
    state: Mutex<State>,
}

impl std::fmt::Debug for MorphHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MorphHost").finish_non_exhaustive()
    }
}

impl MorphHost {
    /// A host with no channels.
    #[must_use]
    pub fn new(bridge: Arc<dyn EngineBridge>, cosave: Arc<Mutex<CoSaveStore>>) -> Self {
        Self {
            bridge,
            cosave,
            registry: RwLock::new(Arc::new(MorphRegistry::default())),
            load_order: RwLock::new(Vec::new()),
            actors_per_frame: std::sync::atomic::AtomicUsize::new(DEFAULT_ACTORS_PER_FRAME),
            state: Mutex::new(State::default()),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The declared channels.
    #[must_use]
    pub fn registry(&self) -> Arc<MorphRegistry> {
        Arc::clone(&self.registry.read().unwrap_or_else(|e| e.into_inner()))
    }

    /// Installs the channels and load order after the character data loads.
    pub fn load(&self, registry: MorphRegistry, load_order: Vec<String>) {
        *self.registry.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(registry);
        *self.load_order.write().unwrap_or_else(|e| e.into_inner()) = load_order;
    }

    /// Declares `(id, min, max)` channels (default 0) and a load order, for tests in other
    /// crates that have no mod folders.
    #[doc(hidden)]
    pub fn load_channels_for_tests(&self, channels: &[(&str, f32, f32)], order: &[&str]) {
        let mut reg = MorphRegistry::default();
        for (id, min, max) in channels {
            let mod_id = id.split_once(':').map_or(*id, |(m, _)| m);
            reg.insert(
                fablex_character::MorphChannelDef {
                    id: (*id).to_owned(),
                    min: *min,
                    max: *max,
                    default: 0.0,
                    description: String::new(),
                },
                mod_id,
            );
        }
        self.load(reg, order.iter().map(|s| (*s).to_owned()).collect());
    }

    /// Sets how many actors are sent to the engine per frame (at least 1).
    pub fn set_actors_per_frame(&self, n: usize) {
        self.actors_per_frame
            .store(n.max(1), std::sync::atomic::Ordering::Relaxed);
    }

    /// `true` when the engine applies morph weights on this build.
    #[must_use]
    pub fn live(&self) -> bool {
        self.bridge.capabilities().has(MORPHS_CAPABILITY)
    }

    fn world(&self) -> Option<&dyn ActorWorld> {
        self.bridge.actor_world()
    }

    fn handle_of(&self, id: PersistentActorId) -> Option<ActorHandle> {
        self.world()?.handle_of(id)
    }

    fn is_player(&self, id: PersistentActorId) -> bool {
        let h = self.handle_of(id);
        h.is_some() && h == self.world().and_then(ActorWorld::player)
    }

    /// Reads every mod's saved values for `id` into memory, once per session.
    fn hydrate(&self, st: &mut State, id: PersistentActorId) {
        if !st.hydrated.insert(id) {
            return;
        }
        let reg = self.registry();
        let order = self
            .load_order
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let store = self.cosave.lock().unwrap_or_else(|e| e.into_inner());
        let entry = st.actors.entry(id).or_default();
        for mod_id in &order {
            let Ok(scoped) = store.scoped(mod_id) else {
                continue;
            };
            let Ok(view) = scoped.actor(id.raw()) else {
                continue;
            };
            let Ok(Some(saved)) = view.get_json::<BTreeMap<String, f32>>(MORPH_SLUG) else {
                continue;
            };
            for (channel, v) in saved {
                // Values of channels no installed mod declares stay in the co-save untouched.
                if reg.get(&channel).is_some() && v.is_finite() {
                    entry.morphs.hydrate(mod_id, &channel, v);
                }
            }
        }
    }

    fn save_value(
        &self,
        mod_id: &str,
        id: PersistentActorId,
        f: impl FnOnce(&mut BTreeMap<String, f32>),
    ) -> Result<(), MorphError> {
        let mut store = self.cosave.lock().unwrap_or_else(|e| e.into_inner());
        let mut scoped = store
            .scoped_mut(mod_id)
            .map_err(|e| MorphError::Save(e.to_string()))?;
        let mut view = scoped
            .actor(id.raw())
            .map_err(|e| MorphError::Save(e.to_string()))?;
        let mut saved: BTreeMap<String, f32> =
            view.get_json(MORPH_SLUG).ok().flatten().unwrap_or_default();
        f(&mut saved);
        if saved.is_empty() {
            view.delete(MORPH_SLUG)
                .map_err(|e| MorphError::Save(e.to_string()))?;
        } else {
            view.set_json(MORPH_SLUG, &saved)
                .map_err(|e| MorphError::Save(e.to_string()))?;
        }
        Ok(())
    }

    fn status_for(&self, id: PersistentActorId) -> MorphStatus {
        match (self.live(), self.handle_of(id).is_some()) {
            (false, _) => MorphStatus::NotAppliedYet,
            (true, true) => MorphStatus::Applied,
            (true, false) => MorphStatus::Pending,
        }
    }

    /// Writes `mod_id`'s value on `channel` for actor `id`.
    pub fn set(
        &self,
        mod_id: &str,
        id: PersistentActorId,
        channel: &str,
        w: MorphWrite,
    ) -> Result<MorphStatus, MorphError> {
        self.set_with_save_policy(mod_id, id, channel, w, false)
    }

    pub(crate) fn set_with_save_policy(
        &self,
        mod_id: &str,
        id: PersistentActorId,
        channel: &str,
        w: MorphWrite,
        save_disabled: bool,
    ) -> Result<MorphStatus, MorphError> {
        if !id.is_valid() {
            return Err(MorphError::Invalid("actor ID must not be 0".to_owned()));
        }
        w.validate().map_err(MorphError::Invalid)?;
        let reg = self.registry();
        if reg.get(channel).is_none() {
            return Err(MorphError::UnknownChannel(channel.to_owned()));
        }
        let mut st = self.state();
        if let Some(why) = st.excluded.get(&id) {
            return Err(MorphError::Excluded {
                id,
                why: why.clone(),
            });
        }
        if w.save && save_disabled {
            return Err(MorphError::Save(format!(
                "mod '{mod_id}' is disabled for this save"
            )));
        }
        self.hydrate(&mut st, id);
        if w.save {
            self.save_value(mod_id, id, |m| {
                m.insert(channel.to_owned(), w.value);
            })?;
        }
        st.actors
            .entry(id)
            .or_default()
            .morphs
            .set(mod_id, channel, &w);
        let front = self.is_player(id);
        st.enqueue(id, front);
        drop(st);
        Ok(self.status_for(id))
    }

    /// `mod_id`'s own target on `channel` (what it last wrote), or `None`.
    pub fn get(
        &self,
        mod_id: &str,
        id: PersistentActorId,
        channel: &str,
    ) -> Result<Option<f32>, MorphError> {
        if self.registry().get(channel).is_none() {
            return Err(MorphError::UnknownChannel(channel.to_owned()));
        }
        let mut st = self.state();
        self.hydrate(&mut st, id);
        Ok(st
            .actors
            .get(&id)
            .and_then(|e| e.morphs.get(mod_id, channel))
            .map(fablex_character::Contribution::target))
    }

    /// The composed value of `channel` on actor `id` now (every mod, the body, the default).
    pub fn value(&self, id: PersistentActorId, channel: &str) -> Result<f32, MorphError> {
        let reg = self.registry();
        let Some(ch) = reg.get(channel) else {
            return Err(MorphError::UnknownChannel(channel.to_owned()));
        };
        let mut st = self.state();
        self.hydrate(&mut st, id);
        Ok(st
            .actors
            .get(&id)
            .and_then(|e| e.morphs.value(&reg, &e.base, channel))
            .unwrap_or_else(|| ch.clamp(ch.def.default)))
    }

    /// Removes `mod_id`'s values on `channel` (every channel when `None`), saved ones too.
    /// Returns `true` if it had any.
    pub fn clear(
        &self,
        mod_id: &str,
        id: PersistentActorId,
        channel: Option<&str>,
    ) -> Result<bool, MorphError> {
        self.clear_with_save_policy(mod_id, id, channel, false)
    }

    pub(crate) fn clear_with_save_policy(
        &self,
        mod_id: &str,
        id: PersistentActorId,
        channel: Option<&str>,
        save_disabled: bool,
    ) -> Result<bool, MorphError> {
        if let Some(c) = channel {
            if self.registry().get(c).is_none() {
                return Err(MorphError::UnknownChannel(c.to_owned()));
            }
        }
        if save_disabled {
            return Err(MorphError::Save(format!(
                "mod '{mod_id}' is disabled for this save"
            )));
        }
        let mut st = self.state();
        self.hydrate(&mut st, id);
        // Even removing a key can grow compact JSON when remaining values are
        // re-encoded. Commit the save before changing the live contribution.
        let mut had_saved = false;
        self.save_value(mod_id, id, |m| match channel {
            Some(c) => had_saved = m.remove(c).is_some(),
            None => {
                had_saved = !m.is_empty();
                m.clear();
            }
        })?;
        let removed = st
            .actors
            .get_mut(&id)
            .map(|e| e.morphs.clear(mod_id, channel))
            .unwrap_or_default();
        if !removed.is_empty() {
            st.enqueue(id, false);
        }
        Ok(!removed.is_empty() || had_saved)
    }

    /// Sets the body package's `shape_defaults` for an actor (called after its body is
    /// decided).
    pub fn set_base(
        &self,
        id: PersistentActorId,
        package: Option<String>,
        base: BTreeMap<String, f32>,
    ) {
        let mut st = self.state();
        let e = st.actors.entry(id).or_default();
        if e.base != base || e.base_package != package {
            e.base = base;
            e.base_package = package;
            st.enqueue(id, false);
        }
    }

    /// Marks a loaded actor as excluded by the player (`Some(entry)`) or not.
    pub fn set_excluded(&self, id: PersistentActorId, why: Option<String>) {
        let mut st = self.state();
        match why {
            Some(w) => {
                st.excluded.insert(id, w);
            }
            None => {
                st.excluded.remove(&id);
            }
        }
    }

    /// An actor's model was (re)built: the engine has reset its weights, so everything is sent
    /// again.
    pub fn on_model_ready(&self, id: PersistentActorId) {
        let mut st = self.state();
        self.hydrate(&mut st, id);
        let is_player = self.is_player(id);
        if let Some(e) = st.actors.get_mut(&id) {
            e.last_applied.clear();
        }
        st.enqueue(id, is_player);
    }

    /// An actor unloaded: its values stay in memory (and in the co-save), the engine copy is
    /// gone.
    pub fn on_unloaded(&self, id: PersistentActorId) {
        let mut st = self.state();
        if let Some(e) = st.actors.get_mut(&id) {
            e.last_applied.clear();
            if e.morphs.is_empty() && e.base.is_empty() {
                st.actors.remove(&id);
                st.hydrated.remove(&id);
            }
        }
    }

    /// A save is being loaded: forget everything; values come back from the new co-save.
    pub fn reset(&self) {
        let mut st = self.state();
        let stats = st.stats;
        *st = State::default();
        st.stats.engine_calls = stats.engine_calls;
        st.stats.values_sent = stats.values_sent;
    }

    /// Advances transitions by `dt` seconds and sends changed actors to the engine within
    /// the per-frame budget. Returns warnings to log (`(actor, message)`).
    pub fn tick(&self, dt: f32) -> Vec<String> {
        let mut logs = Vec::new();
        let reg = self.registry();
        let mut st = self.state();
        if st.actors.is_empty() {
            return logs;
        }
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        let moving: Vec<PersistentActorId> = st
            .actors
            .iter_mut()
            .filter_map(|(id, e)| e.morphs.advance(dt).then_some(*id))
            .collect();
        for id in moving {
            st.enqueue(id, false);
        }
        if !self.live() {
            return logs;
        }
        let Some(world) = self.world() else {
            return logs;
        };
        let budget = self
            .actors_per_frame
            .load(std::sync::atomic::Ordering::Relaxed);
        let mut sent = 0usize;
        while sent < budget {
            let Some(id) = st.queue.pop_front() else {
                break;
            };
            st.queued.remove(&id);
            if st.excluded.contains_key(&id) {
                continue; // the player keeps this actor as the game made it
            }
            let Some(handle) = world.handle_of(id) else {
                continue; // not loaded: sent again at actor.model_ready
            };
            let Some(e) = st.actors.get_mut(&id) else {
                continue;
            };
            let settled = !e.morphs.moving();
            let now = e.morphs.composed(&reg, &e.base);
            let changes = diff_for_apply(&reg, &mut e.last_applied, &now, settled);
            if !changes.is_empty() {
                st.stats.engine_calls += 1;
                st.stats.values_sent += changes.len() as u64;
                if let Err(err) = world.set_morph_weights(handle, &changes) {
                    logs.push(format!("could not set morph weights on actor {id}: {err}"));
                    if let Some(e) = st.actors.get_mut(&id) {
                        e.last_applied.clear();
                    }
                }
                sent += 1;
            }
            // A running transition whose step was under the epsilon is queued again by the
            // next tick's advance.
        }
        logs
    }

    /// Channels declared by installed mods, for `fablex.morphs.channels()`.
    #[must_use]
    pub fn channels_json(&self) -> JsonValue {
        let reg = self.registry();
        JsonValue::Array(
            reg.channels
                .values()
                .map(|c| {
                    json!({
                        "id": c.def.id,
                        "mod": c.mod_id,
                        "min": c.def.min,
                        "max": c.def.max,
                        "default": c.def.default,
                        "description": c.def.description,
                    })
                })
                .collect(),
        )
    }

    /// `actor explain` data: each touched channel's value and who contributed what.
    #[must_use]
    pub fn explain(&self, id: PersistentActorId) -> JsonValue {
        let reg = self.registry();
        let mut st = self.state();
        self.hydrate(&mut st, id);
        match st.actors.get(&id) {
            Some(e) => e.morphs.explain(&reg, &e.base, e.base_package.as_deref()),
            None => JsonValue::Object(serde_json::Map::new()),
        }
    }

    /// Counters.
    #[must_use]
    pub fn stats(&self) -> MorphStats {
        let st = self.state();
        MorphStats {
            actors: st.actors.len(),
            queued: st.queue.len(),
            ..st.stats
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refused_morph_clear_preserves_live_target_and_journal() {
        let mut store = CoSaveStore::new();
        store.set_journal_enabled(true);
        // Each compact integer becomes a longer floating-point token on rewrite.
        let mut saved = serde_json::json!({"shapes:size": 0.5});
        for i in 0..16 {
            saved[format!("extra:{i}")] = 1.into();
        }
        let mut scoped = store.scoped_mut("shapes").unwrap();
        scoped.set("global", b"kept".to_vec()).unwrap();
        scoped
            .actor(42)
            .unwrap()
            .set_json(MORPH_SLUG, &saved)
            .unwrap();
        store.set_mod_total_limit(store.mod_total_bytes("shapes"));
        let before = store.clone();
        let cosave = Arc::new(Mutex::new(store));
        let host = MorphHost::new(
            Arc::new(fablex_bridge_api::MockEngineBridge::new()),
            Arc::clone(&cosave),
        );
        host.load_channels_for_tests(&[("shapes:size", 0.0, 1.0)], &["shapes"]);
        let id = PersistentActorId(42);
        assert_eq!(host.get("shapes", id, "shapes:size").unwrap(), Some(0.5));
        assert!(matches!(
            host.set("shapes", id, "shapes:size", MorphWrite::instant(0.75)),
            Err(MorphError::Save(_))
        ));
        assert_eq!(host.get("shapes", id, "shapes:size").unwrap(), Some(0.5));
        assert!(matches!(
            host.clear("shapes", id, Some("shapes:size")),
            Err(MorphError::Save(_))
        ));
        assert_eq!(host.get("shapes", id, "shapes:size").unwrap(), Some(0.5));
        assert_eq!(*cosave.lock().unwrap(), before);
    }
}
