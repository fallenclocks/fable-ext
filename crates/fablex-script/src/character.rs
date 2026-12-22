//! The character data layer at runtime: actor events from the engine bridge, per-actor
//! decisions, explicit body assignments and Lua delivery of actor events.
//!
//! Each frame [`CharacterRuntime::pump`] drains the bridge's [`ActorWorld`] events. Core work
//! happens at once, in native code: at `actor.model_ready` the actor's tags and body are
//! resolved (no Lua runs) and applied, and writes made while it was unloaded are replayed.
//! Then the events are queued for Lua and delivered within the frame budget: never dropped,
//! late if needed, in order, with `actor.equipment_changed` coalesced per actor per frame.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use fablex_bridge_api::{
    ActorEvent, ActorEventKind, ActorFacts, ActorHandle, ActorWorld, EngineBridge,
    PersistentActorId,
};
use fablex_character::{
    ActorContext, CharacterData, CharacterModInput, CustomConditionFn, CustomConditions, Decision,
    ExclusionList, ExplicitBody, NoMeshBones, PendingActorWrites, VariantPool, BODY_SLUG,
};
use fablex_scene::Diagnostic;
use fablex_sdk::CoSaveStore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as JsonValue};

use crate::events::{ActorSubject, EventBus};

/// What an explicit body assignment stores in the co-save (per actor, under the assigning mod).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StoredBody {
    pub package: String,
    #[serde(default)]
    pub exclusive: bool,
}

/// A registry write recorded for an actor that is not loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PendingWrite {
    /// A body assignment changed (stored in the co-save); re-resolve at the next model build.
    Body { mod_id: String },
}

/// Core state of one loaded actor.
#[derive(Debug, Clone)]
pub(crate) struct ActorState {
    pub ctx: Arc<ActorContext>,
    pub body: Decision,
    /// `(area, package)` held in the variant pool.
    pool_slot: Option<(String, String)>,
}

/// An actor event waiting for Lua delivery, with what filters need.
#[derive(Debug, Clone)]
struct QueuedEvent {
    // Empty on first dispatch. Only IDs survive a deferral, never handlers or VMs.
    remaining: Vec<u64>,
    event: ActorEvent,
    tags: Arc<Vec<String>>,
}

impl ActorSubject for QueuedEvent {
    fn template(&self) -> &str {
        &self.event.template_id
    }
    fn has_tag(&self, tag: &str) -> bool {
        self.tags.binary_search_by(|t| t.as_str().cmp(tag)).is_ok()
    }
}

/// Counters for tests and `perf`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CharacterStats {
    /// Body decisions computed.
    pub body_resolves: u64,
    /// Actor events drained from the bridge.
    pub events_in: u64,
    /// Actor events delivered to the bus.
    pub events_delivered: u64,
    /// Actor events waiting for delivery.
    pub events_queued: usize,
}

#[derive(Default)]
struct Inner {
    actors: HashMap<PersistentActorId, ActorState>,
    pool: VariantPool,
    pending: PendingActorWrites<PendingWrite>,
    /// Runtime `FX-W610` pairs already reported: losing rules by winning rule.
    reported_pairs: HashMap<String, HashSet<String>>,
    /// `(actor, code)` already logged, so per-actor notices appear once a session.
    reported_actor_codes: BTreeSet<(PersistentActorId, &'static str)>,
    stats: CharacterStats,
}

/// Runtime of the character data layer, shared by the host and the Lua bindings.
pub(crate) struct CharacterRuntime {
    data: RwLock<Arc<CharacterData>>,
    custom: Mutex<CustomConditions>,
    inner: Mutex<Inner>,
    queue: Mutex<VecDeque<QueuedEvent>>,
    warned_unfiltered: Mutex<BTreeSet<String>>,
    load_order: RwLock<Vec<String>>,
}

impl std::fmt::Debug for CharacterRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CharacterRuntime").finish_non_exhaustive()
    }
}

/// A log line the runtime wants written (mod, level, message).
pub(crate) type LogLine = (String, &'static str, String);

impl CharacterRuntime {
    pub fn new() -> Self {
        Self {
            data: RwLock::new(Arc::new(CharacterData::empty())),
            custom: Mutex::new(CustomConditions::new()),
            inner: Mutex::new(Inner::default()),
            queue: Mutex::new(VecDeque::new()),
            warned_unfiltered: Mutex::new(BTreeSet::new()),
            load_order: RwLock::new(Vec::new()),
        }
    }

    pub fn data(&self) -> Arc<CharacterData> {
        Arc::clone(&self.data.read().unwrap_or_else(|e| e.into_inner()))
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn register_condition(&self, ty: &str, f: CustomConditionFn) -> bool {
        self.custom
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .register(ty, f)
    }

    pub fn set_variant_cap(&self, cap: usize) {
        self.inner().pool.set_cap(cap);
    }

    pub fn stats(&self) -> CharacterStats {
        let mut s = self.inner().stats;
        s.events_queued = self.queue.lock().unwrap_or_else(|e| e.into_inner()).len();
        s
    }

    /// Loads every mod's character data and returns the diagnostics.
    pub fn load(&self, mods: &[CharacterModInput], exclusions: ExclusionList) -> Vec<Diagnostic> {
        let custom = self
            .custom
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let (data, diags) = CharacterData::load(mods, exclusions, custom, &NoMeshBones);
        *self.load_order.write().unwrap_or_else(|e| e.into_inner()) =
            mods.iter().map(|m| m.mod_id.clone()).collect();
        *self.data.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(data);
        diags
    }

    /// Warns once per mod about an unfiltered subscription to an actor topic.
    pub fn first_unfiltered(&self, mod_id: &str) -> bool {
        self.warned_unfiltered
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(mod_id.to_owned())
    }

    /// The per-save seed for stable picks.
    pub fn seed(cosave: &Mutex<CoSaveStore>) -> u64 {
        cosave
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .character_seed()
    }

    /// Explicit body assignments stored for `actor`, by load order.
    pub fn explicit_bodies(
        &self,
        cosave: &Mutex<CoSaveStore>,
        actor: PersistentActorId,
    ) -> Vec<ExplicitBody> {
        let order = self
            .load_order
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let store = cosave.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for (load_index, mod_id) in order.iter().enumerate() {
            let Ok(scoped) = store.scoped(mod_id) else {
                continue;
            };
            let Ok(view) = scoped.actor(actor.raw()) else {
                continue;
            };
            if let Ok(Some(stored)) = view.get_json::<StoredBody>(BODY_SLUG) {
                out.push(ExplicitBody {
                    mod_id: mod_id.clone(),
                    load_index,
                    package: stored.package,
                    exclusive: stored.exclusive,
                });
            }
        }
        out
    }

    pub fn actor_state(&self, id: PersistentActorId) -> Option<ActorState> {
        self.inner().actors.get(&id).cloned()
    }

    pub fn record_pending(&self, actor: PersistentActorId, write: PendingWrite) {
        self.inner().pending.push(actor, write);
    }

    pub fn pending_for(&self, actor: PersistentActorId) -> usize {
        self.inner().pending.pending_for(actor)
    }

    /// Context for an actor from the world (fresh facts and equipment).
    fn context(
        &self,
        data: &CharacterData,
        world: &dyn ActorWorld,
        handle: ActorHandle,
    ) -> Option<ActorContext> {
        let facts: ActorFacts = world.facts(handle)?;
        let equipment = world.equipment(handle).unwrap_or_default();
        Some(data.actor_context(facts, equipment))
    }

    /// Resolves and applies an actor's body. Returns log lines.
    fn refresh_actor(
        &self,
        bridge: &dyn EngineBridge,
        world: &dyn ActorWorld,
        cosave: &Mutex<CoSaveStore>,
        handle: ActorHandle,
        apply: bool,
        logs: &mut Vec<LogLine>,
    ) -> Option<(Decision, Decision)> {
        let data = self.data();
        let ctx = self.context(&data, world, handle)?;
        let id = ctx.facts.id;
        let seed = Self::seed(cosave);
        let explicit = self.explicit_bodies(cosave, id);
        let mut inner = self.inner();
        // Release this actor's own pool slot before choosing, so it can keep its package.
        let old = inner.actors.remove(&id);
        if let Some((area, pkg)) = old.as_ref().and_then(|s| s.pool_slot.clone()) {
            inner.pool.release(&area, &pkg);
        }
        let decision = data.resolve_body(&ctx, &explicit, Some(&inner.pool), seed);
        inner.stats.body_resolves += 1;
        let pool_slot = decision.value.clone().map(|p| (ctx.facts.area.clone(), p));
        if let Some((area, pkg)) = &pool_slot {
            inner.pool.acquire(area, pkg);
        }
        self.note_decision(&mut inner, &ctx, &decision, logs);
        let previous = old
            .map(|s| s.body)
            .unwrap_or_else(|| Decision::vanilla("body", "not resolved yet"));
        inner.actors.insert(
            id,
            ActorState {
                ctx: Arc::new(ctx),
                body: decision.clone(),
                pool_slot,
            },
        );
        drop(inner);
        if apply && bridge.capabilities().has("bodies.assign") {
            let vpath = decision
                .value
                .as_deref()
                .and_then(|p| data.bodies().packages.get(p))
                .map(|p| p.mesh_vpath.clone());
            if let Err(e) = world.set_body_override(handle, vpath.as_ref()) {
                logs.push((
                    "fablex-character".to_owned(),
                    "warn",
                    format!("could not apply body to actor {}: {e}", id),
                ));
            }
        }
        Some((previous, decision))
    }

    fn note_decision(
        &self,
        inner: &mut Inner,
        ctx: &ActorContext,
        d: &Decision,
        logs: &mut Vec<LogLine>,
    ) {
        let id = ctx.facts.id;
        if let Some(code) = d.code.as_deref() {
            let code: &'static str = match code {
                "FX-W604" => "FX-W604",
                "FX-W612" => "FX-W612",
                "FX-I613" => "FX-I613",
                "FX-E611" => "FX-E611",
                _ => "",
            };
            if !code.is_empty() && inner.reported_actor_codes.insert((id, code)) {
                let level = match code {
                    "FX-I613" => "info",
                    "FX-E611" => "error",
                    _ => "warn",
                };
                logs.push((
                    d.source_mod
                        .clone()
                        .unwrap_or_else(|| "fablex-character".to_owned()),
                    level,
                    format!(
                        "{code}: actor {id} ({}): {}",
                        ctx.facts.template_id, d.reason
                    ),
                ));
            }
        }
        // Runtime FX-W610: two mods' rules both matched this actor. Once per pair of rules.
        if let (Some(win_mod), Some(win_rule)) = (&d.source_mod, &d.rule_id) {
            // Most pairs were reported long ago, so look before copying any names.
            let mut reported = inner.reported_pairs.remove(win_rule).unwrap_or_default();
            for l in d.losers.iter() {
                let Some(lose_rule) = l.rule_id() else {
                    continue;
                };
                if l.mod_id() == win_mod {
                    continue;
                }
                if !reported.contains(lose_rule) {
                    reported.insert(lose_rule.to_owned());
                    logs.push((
                        win_mod.clone(),
                        "warn",
                        format!(
                            "FX-W610: body rules {win_rule} ({win_mod}) and {lose_rule} ({}) both match actor {id} ({}); {} Neither mod is disabled.",
                            l.mod_id(), ctx.facts.template_id, l.why()
                        ),
                    ));
                }
            }
            if !reported.is_empty() {
                inner.reported_pairs.insert(win_rule.clone(), reported);
            }
        }
    }

    /// Re-resolves a loaded actor now (after `bodies.assign` / `clear`), applying the result.
    /// Returns `true` if the body changed.
    pub fn reapply(
        &self,
        bridge: &dyn EngineBridge,
        cosave: &Mutex<CoSaveStore>,
        id: PersistentActorId,
        logs: &mut Vec<LogLine>,
    ) -> Option<bool> {
        let world = bridge.actor_world()?;
        let handle = world.handle_of(id)?;
        let (before, after) = self.refresh_actor(bridge, world, cosave, handle, true, logs)?;
        let changed = before.value != after.value;
        if changed {
            let tags = self
                .actor_state(id)
                .map(|s| Arc::new(s.ctx.tag_names.clone()))
                .unwrap_or_default();
            let template_id = world
                .facts(handle)
                .map(|f| f.template_id)
                .unwrap_or_default();
            self.queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push_back(QueuedEvent {
                    remaining: Vec::new(),
                    event: ActorEvent {
                        kind: ActorEventKind::AppearanceChanged,
                        handle,
                        id,
                        template_id,
                    },
                    tags,
                });
        }
        Some(changed)
    }

    /// Drains the bridge's actor events, does the core work for each, and queues them for Lua.
    pub fn pump(
        &self,
        bridge: &dyn EngineBridge,
        cosave: &Mutex<CoSaveStore>,
        unloaded: &mut Vec<PersistentActorId>,
        model_ready: &mut Vec<PersistentActorId>,
    ) -> Vec<LogLine> {
        let mut logs = Vec::new();
        let Some(world) = bridge.actor_world() else {
            return logs;
        };
        let mut events = Vec::new();
        world.drain_events(&mut events);
        if events.is_empty() {
            return logs;
        }
        self.inner().stats.events_in += events.len() as u64;
        let mut queued = Vec::with_capacity(events.len());
        let mut equip_seen: BTreeSet<PersistentActorId> = BTreeSet::new();
        for ev in events {
            match ev.kind {
                ActorEventKind::ModelReady => {
                    let writes = self.inner().pending.take(ev.id);
                    if !writes.is_empty() {
                        logs.push((
                            "fablex-character".to_owned(),
                            "debug",
                            format!(
                                "replaying {} pending write(s) for actor {}",
                                writes.len(),
                                ev.id
                            ),
                        ));
                    }
                    self.refresh_actor(bridge, world, cosave, ev.handle, true, &mut logs);
                    model_ready.push(ev.id);
                }
                ActorEventKind::Unloaded => {
                    unloaded.push(ev.id);
                    let mut inner = self.inner();
                    if let Some(state) = inner.actors.remove(&ev.id) {
                        if let Some((area, pkg)) = state.pool_slot {
                            inner.pool.release(&area, &pkg);
                        }
                    }
                }
                ActorEventKind::EquipmentChanged => {
                    let data = self.data();
                    if data.bodies().depends_on_equipment() {
                        // Decisions that read equipment are re-evaluated now; the model build
                        // that follows applies them.
                        self.refresh_actor(bridge, world, cosave, ev.handle, false, &mut logs);
                    } else if let Some(ctx) = self.context(&data, world, ev.handle) {
                        if let Some(s) = self.inner().actors.get_mut(&ev.id) {
                            s.ctx = Arc::new(ctx);
                        }
                    }
                    // Coalesce: one equipment_changed per actor per frame for Lua.
                    if !equip_seen.insert(ev.id) {
                        continue;
                    }
                }
                ActorEventKind::Spawned
                | ActorEventKind::AppearanceChanged
                | ActorEventKind::Died => {}
            }
            let tags = self
                .actor_state(ev.id)
                .map(|s| Arc::new(s.ctx.tag_names.clone()))
                .or_else(|| {
                    let data = self.data();
                    self.context(&data, world, ev.handle)
                        .map(|c| Arc::new(c.tag_names))
                })
                .unwrap_or_default();
            queued.push(QueuedEvent {
                event: ev,
                tags,
                remaining: Vec::new(),
            });
        }
        self.queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(queued);
        logs
    }

    /// Delivers queued actor events to the bus until `budget` is spent (at least one per call;
    /// a zero budget delivers everything). Returns how many were delivered.
    pub fn deliver(
        &self,
        bus: &EventBus,
        start: Instant,
        budget: Duration,
        blocked: impl Fn(&str) -> bool,
    ) -> usize {
        let mut deferred = Vec::new();
        let mut delivered = 0usize;
        loop {
            if (delivered > 0 || !deferred.is_empty())
                && !budget.is_zero()
                && start.elapsed() >= budget
            {
                break;
            }
            let Some(mut q) = self
                .queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop_front()
            else {
                break;
            };
            let ev = &q.event;
            let mut remaining = Vec::new();
            let _ = bus.emit_actor_when(
                ev.kind.topic(),
                &q,
                || {
                    json!({
                        "actor": ev.handle.to_raw(),
                        "id": ev.id,
                        "template": ev.template_id,
                    })
                },
                |id, owner| {
                    // Subscriptions are appended in registration order, but IDs may
                    // be allocated concurrently. Search the sorted retry set.
                    if !q.remaining.is_empty() && q.remaining.binary_search(&id).is_err() {
                        return false;
                    }
                    if blocked(owner) {
                        remaining.push(id);
                        return false;
                    }
                    true
                },
            );
            if remaining.is_empty() {
                delivered += 1;
            } else {
                remaining.sort_unstable();
                q.remaining = remaining;
                deferred.push(q);
            }
        }
        if !deferred.is_empty() {
            let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            for event in deferred.into_iter().rev() {
                queue.push_front(event);
            }
        }
        self.inner().stats.events_delivered += delivered as u64;
        delivered
    }

    /// Forgets per-actor state (a save is being loaded; every actor reloads).
    pub fn reset_actors(&self) {
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).clear();
        let mut inner = self.inner();
        inner.actors.clear();
        inner.pending.clear();
        let cap = inner.pool.cap();
        inner.pool = VariantPool::new(cap);
    }

    /// `actor explain` data for one loaded actor.
    pub fn explain(&self, world: &dyn ActorWorld, handle: ActorHandle) -> Option<JsonValue> {
        let facts = world.facts(handle)?;
        let state = self.actor_state(facts.id);
        let data = self.data();
        let pending = self.pending_for(facts.id);
        let (tags, excluded_by, body) = match &state {
            Some(s) => (
                s.ctx.tag_names.clone(),
                s.ctx.excluded_by.clone(),
                serde_json::to_value(&s.body).unwrap_or_default(),
            ),
            None => (Vec::new(), None, JsonValue::Null),
        };
        let equipment = world.equipment(handle).unwrap_or_default();
        Some(json!({
            "handle": handle.to_raw(),
            "id": facts.id,
            "template": facts.template_id,
            "facts": {
                "body_type": facts.body_type,
                "species": facts.species,
                "faction": facts.faction,
                "age_class": facts.age_class.as_str(),
                "area": facts.area,
            },
            "equipment": equipment.iter().map(|e| json!({
                "slot": e.slot, "item": e.item_id, "tags": data.item_tags(&e.item_id),
            })).collect::<Vec<_>>(),
            "tags": tags,
            "excluded_by": excluded_by,
            "pending_writes": pending,
            "body": body,
        }))
    }

    /// Decisions for up to `limit` loaded actors, player first (for crash bundles).
    pub fn decisions_json(&self, world: &dyn ActorWorld, limit: usize) -> JsonValue {
        let mut handles = world.loaded();
        handles.sort_by_key(|h| (*h != ActorHandle::PLAYER, *h));
        let out: Vec<JsonValue> = handles
            .into_iter()
            .filter_map(|h| self.explain(world, h))
            .take(limit)
            .collect();
        JsonValue::Array(out)
    }
}

/// `(mod, exclusive package)` of another mod's exclusive claim on `actor`, if any.
pub(crate) fn exclusive_holder(
    explicit: &[ExplicitBody],
    except: &str,
) -> Option<(String, String)> {
    explicit
        .iter()
        .find(|e| e.exclusive && e.mod_id != except)
        .map(|e| (e.mod_id.clone(), e.package.clone()))
}

/// Mod inputs for every resolved mod with a folder.
pub(crate) fn mod_inputs(mods: &[fablex_scene::ResolvedMod]) -> Vec<CharacterModInput> {
    mods.iter()
        .filter_map(|m| {
            m.mod_dir.as_ref().map(|d| CharacterModInput {
                mod_id: m.mod_id.clone(),
                mod_dir: d.clone(),
            })
        })
        .collect()
}
