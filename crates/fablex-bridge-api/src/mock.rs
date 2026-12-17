//! Deterministic, thread-safe in-memory [`MockEngineBridge`] and six concrete
//! `Mock*Bridge` RPG domain implementations for headless CI and mod unit testing.

pub mod quest;

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::RwLock;

use fablex_sdk::validate_namespaced_key;

use crate::bridge::{EngineBridge, FableRpgBridge};
use crate::capabilities::CapabilitySet;
use crate::domains::{
    CharacterSlot, CombatDamageCallback, CombatDamageEvent, CombatFinisherCallback,
    CombatFinisherEvent, DemonDoorCallback, DemonDoorEvent, EncounterSpawnCallback,
    EncounterSpawnEvent, FableCharacterBridge, FableCombatBridge, FableEconomyBridge,
    FableNpcSocialBridge, FableUiBridge, FableWorldBridge, JobRewardCallback, JobRewardEvent,
    NpcRelationshipCallback, NpcRelationshipEvent, NpcRoutineCallback, NpcRoutineEvent,
    PriceCalcCallback, PriceCalcEvent, PropertyRentCallback, PropertyRentEvent, QuestStageCallback,
    QuestStageEvent, RegionStreamCallback, RegionStreamEvent, ShopPopulateCallback,
    ShopPopulateEvent, SpellUpgradeCallback, SpellUpgradeEvent, WardrobeItem,
};
use crate::error::{BridgeError, BridgeResult};
use crate::gameplay::{GameplayBridge, InMemoryGameplayBridge};
use crate::pattern::BytePattern;
use crate::types::{
    CallbackFn, CallbackHandle, DomainId, EntityHandle, GameBuildInfo, HookContext, HookControl,
    HookPoint, OverrideHandle, OverrideSource, PersistentActorId,
};
use crate::vpath::VPath;

fn read_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|e| e.into_inner())
}

fn write_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(|e| e.into_inner())
}

fn next_id(counter: &AtomicU64) -> u64 {
    counter.fetch_add(1, Ordering::Relaxed)
}

fn validate_non_empty(param: &'static str, value: &str) -> BridgeResult<()> {
    if value.is_empty() {
        return Err(BridgeError::InvalidArgument {
            param,
            reason: format!("{param} must not be empty"),
        });
    }
    Ok(())
}

fn validate_finite(param: &'static str, value: f32) -> BridgeResult<()> {
    if !value.is_finite() {
        return Err(BridgeError::InvalidArgument {
            param,
            reason: format!("{param} must be a finite floating-point number"),
        });
    }
    Ok(())
}

struct RegisteredHook<F> {
    handle: CallbackHandle,
    priority: i32,
    seq: u64,
    callback: F,
}

fn remove_hook_by_handle<F>(
    hooks_lock: &RwLock<Vec<RegisteredHook<F>>>,
    handle: CallbackHandle,
) -> bool {
    let mut g = write_lock(hooks_lock);
    let before = g.len();
    g.retain(|h| h.handle != handle);
    before != g.len()
}

fn dispatch_mut_hooks<E, F>(
    hooks_lock: &RwLock<Vec<RegisteredHook<F>>>,
    event: &mut E,
    invoke: impl Fn(&F, &mut E) -> HookControl,
) -> HookControl
where
    F: Clone,
{
    let snapshot: Vec<F> = {
        let guard = read_lock(hooks_lock);
        let mut ordered: Vec<(i32, u64, F)> = guard
            .iter()
            .map(|h| (h.priority, h.seq, h.callback.clone()))
            .collect();
        ordered.sort_by_key(|(prio, seq, _)| (*prio, *seq));
        ordered.into_iter().map(|(_, _, cb)| cb).collect()
    };

    for cb in snapshot {
        match invoke(&cb, event) {
            HookControl::Continue => {}
            HookControl::StopPropagation => return HookControl::StopPropagation,
            HookControl::Cancel => return HookControl::Cancel,
        }
    }
    HookControl::Continue
}

fn dispatch_ref_hooks<E, F>(
    hooks_lock: &RwLock<Vec<RegisteredHook<F>>>,
    event: &E,
    invoke: impl Fn(&F, &E) -> HookControl,
) -> HookControl
where
    F: Clone,
{
    let snapshot: Vec<F> = {
        let guard = read_lock(hooks_lock);
        let mut ordered: Vec<(i32, u64, F)> = guard
            .iter()
            .map(|h| (h.priority, h.seq, h.callback.clone()))
            .collect();
        ordered.sort_by_key(|(prio, seq, _)| (*prio, *seq));
        ordered.into_iter().map(|(_, _, cb)| cb).collect()
    };

    for cb in snapshot {
        match invoke(&cb, event) {
            HookControl::Continue => {}
            HookControl::StopPropagation => return HookControl::StopPropagation,
            HookControl::Cancel => return HookControl::Cancel,
        }
    }
    HookControl::Continue
}

// ============================================================================
// MockCharacterBridge
// ============================================================================

/// Deterministic in-memory mock implementation of [`FableCharacterBridge`].
#[derive(Default)]
pub struct MockCharacterBridge {
    slot_overrides: RwLock<BTreeMap<(EntityHandle, CharacterSlot), VPath>>,
    morph_weights: RwLock<BTreeMap<(EntityHandle, String), f32>>,
    wardrobe: RwLock<BTreeMap<String, WardrobeItem>>,
}

impl fmt::Debug for MockCharacterBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockCharacterBridge")
            .field("slot_overrides", &read_lock(&self.slot_overrides).len())
            .field("morph_weights", &read_lock(&self.morph_weights).len())
            .field("wardrobe_items", &read_lock(&self.wardrobe).len())
            .finish()
    }
}

impl MockCharacterBridge {
    /// Returns a snapshot of all mounted slot mesh overrides.
    #[must_use]
    pub fn slot_overrides_snapshot(&self) -> BTreeMap<(EntityHandle, CharacterSlot), VPath> {
        read_lock(&self.slot_overrides).clone()
    }

    /// Returns a snapshot of all configured morph weights.
    #[must_use]
    pub fn morph_weights_snapshot(&self) -> BTreeMap<(EntityHandle, String), f32> {
        read_lock(&self.morph_weights).clone()
    }
}

impl FableCharacterBridge for MockCharacterBridge {
    fn set_slot_mesh_override(
        &self,
        entity: EntityHandle,
        slot: CharacterSlot,
        model_vpath: &VPath,
    ) -> BridgeResult<()> {
        write_lock(&self.slot_overrides).insert((entity, slot), model_vpath.clone());
        Ok(())
    }

    fn clear_slot_mesh_override(
        &self,
        entity: EntityHandle,
        slot: CharacterSlot,
    ) -> BridgeResult<()> {
        write_lock(&self.slot_overrides).remove(&(entity, slot));
        Ok(())
    }

    fn get_slot_mesh_override(
        &self,
        entity: EntityHandle,
        slot: CharacterSlot,
    ) -> BridgeResult<Option<VPath>> {
        Ok(read_lock(&self.slot_overrides)
            .get(&(entity, slot))
            .cloned())
    }

    fn get_morph_weight(&self, entity: EntityHandle, morph_id: &str) -> BridgeResult<f32> {
        validate_non_empty("morph_id", morph_id)?;
        Ok(read_lock(&self.morph_weights)
            .get(&(entity, morph_id.to_owned()))
            .copied()
            .unwrap_or(0.0))
    }

    fn set_morph_weight(
        &self,
        entity: EntityHandle,
        morph_id: &str,
        weight: f32,
    ) -> BridgeResult<()> {
        validate_non_empty("morph_id", morph_id)?;
        validate_finite("weight", weight)?;
        write_lock(&self.morph_weights).insert((entity, morph_id.to_owned()), weight);
        Ok(())
    }

    fn register_wardrobe_item(&self, item: WardrobeItem) -> BridgeResult<()> {
        validate_namespaced_key(&item.namespaced_id).map_err(|e| BridgeError::InvalidArgument {
            param: "namespaced_id",
            reason: e.to_string(),
        })?;
        write_lock(&self.wardrobe).insert(item.namespaced_id.clone(), item);
        Ok(())
    }

    fn list_wardrobe_items(&self) -> BridgeResult<Vec<WardrobeItem>> {
        Ok(read_lock(&self.wardrobe).values().cloned().collect())
    }
}

// ============================================================================
// MockUiBridge (the real overlay panel registry; see `crate::overlay_ui`)
// ============================================================================

/// Overlay panel registry used by the mock bridge. It is the same type the live
/// bridge uses, kept under its old name so existing tests keep compiling.
pub type MockUiBridge = crate::overlay_ui::OverlayUiRegistry;

// ============================================================================
// MockEconomyBridge
// ============================================================================

/// Deterministic in-memory mock implementation of [`FableEconomyBridge`].
pub struct MockEconomyBridge {
    next_hook_id: AtomicU64,
    shop_hooks: RwLock<Vec<RegisteredHook<ShopPopulateCallback>>>,
    price_hooks: RwLock<Vec<RegisteredHook<PriceCalcCallback>>>,
    rent_hooks: RwLock<Vec<RegisteredHook<PropertyRentCallback>>>,
    job_hooks: RwLock<Vec<RegisteredHook<JobRewardCallback>>>,
}

impl Default for MockEconomyBridge {
    fn default() -> Self {
        Self {
            next_hook_id: AtomicU64::new(1),
            shop_hooks: RwLock::new(Vec::new()),
            price_hooks: RwLock::new(Vec::new()),
            rent_hooks: RwLock::new(Vec::new()),
            job_hooks: RwLock::new(Vec::new()),
        }
    }
}

impl fmt::Debug for MockEconomyBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockEconomyBridge")
            .field("hook_count", &self.hook_count())
            .finish()
    }
}

impl MockEconomyBridge {
    /// Returns the total number of registered economy hooks across all 4 hook kinds.
    #[must_use]
    pub fn hook_count(&self) -> usize {
        read_lock(&self.shop_hooks).len()
            + read_lock(&self.price_hooks).len()
            + read_lock(&self.rent_hooks).len()
            + read_lock(&self.job_hooks).len()
    }

    /// Dispatches a synthetic shop population event in priority order.
    pub fn trigger_shop_populate(&self, event: &mut ShopPopulateEvent) -> HookControl {
        dispatch_mut_hooks(&self.shop_hooks, event, |cb, ev| cb(ev))
    }

    /// Dispatches a synthetic price calculation event in priority order.
    pub fn trigger_price_calc(&self, event: &mut PriceCalcEvent) -> HookControl {
        dispatch_mut_hooks(&self.price_hooks, event, |cb, ev| cb(ev))
    }

    /// Dispatches a synthetic property rent/wage event in priority order.
    pub fn trigger_property_rent(&self, event: &mut PropertyRentEvent) -> HookControl {
        dispatch_mut_hooks(&self.rent_hooks, event, |cb, ev| cb(ev))
    }

    /// Dispatches a synthetic job reward event in priority order.
    pub fn trigger_job_reward(&self, event: &mut JobRewardEvent) -> HookControl {
        dispatch_mut_hooks(&self.job_hooks, event, |cb, ev| cb(ev))
    }
}

impl FableEconomyBridge for MockEconomyBridge {
    fn register_shop_populate_hook(
        &self,
        priority: i32,
        cb: ShopPopulateCallback,
    ) -> BridgeResult<CallbackHandle> {
        let seq = next_id(&self.next_hook_id);
        let handle = CallbackHandle(seq);
        write_lock(&self.shop_hooks).push(RegisteredHook {
            handle,
            priority,
            seq,
            callback: cb,
        });
        Ok(handle)
    }

    fn register_price_calc_hook(
        &self,
        priority: i32,
        cb: PriceCalcCallback,
    ) -> BridgeResult<CallbackHandle> {
        let seq = next_id(&self.next_hook_id);
        let handle = CallbackHandle(seq);
        write_lock(&self.price_hooks).push(RegisteredHook {
            handle,
            priority,
            seq,
            callback: cb,
        });
        Ok(handle)
    }

    fn register_property_rent_hook(
        &self,
        priority: i32,
        cb: PropertyRentCallback,
    ) -> BridgeResult<CallbackHandle> {
        let seq = next_id(&self.next_hook_id);
        let handle = CallbackHandle(seq);
        write_lock(&self.rent_hooks).push(RegisteredHook {
            handle,
            priority,
            seq,
            callback: cb,
        });
        Ok(handle)
    }

    fn register_job_reward_hook(
        &self,
        priority: i32,
        cb: JobRewardCallback,
    ) -> BridgeResult<CallbackHandle> {
        let seq = next_id(&self.next_hook_id);
        let handle = CallbackHandle(seq);
        write_lock(&self.job_hooks).push(RegisteredHook {
            handle,
            priority,
            seq,
            callback: cb,
        });
        Ok(handle)
    }

    fn unregister_hook(&self, handle: CallbackHandle) -> BridgeResult<()> {
        if remove_hook_by_handle(&self.shop_hooks, handle)
            || remove_hook_by_handle(&self.price_hooks, handle)
            || remove_hook_by_handle(&self.rent_hooks, handle)
            || remove_hook_by_handle(&self.job_hooks, handle)
        {
            return Ok(());
        }
        Err(BridgeError::UnknownHandle {
            kind: "economy_hook",
            handle: handle.raw(),
        })
    }
}

// ============================================================================
// MockNpcSocialBridge
// ============================================================================

/// Deterministic in-memory mock implementation of [`FableNpcSocialBridge`].
pub struct MockNpcSocialBridge {
    next_hook_id: AtomicU64,
    memory_flags: RwLock<BTreeMap<(String, String), i64>>,
    reputations: RwLock<BTreeMap<String, f32>>,
    routine_hooks: RwLock<Vec<RegisteredHook<NpcRoutineCallback>>>,
    relationship_hooks: RwLock<Vec<RegisteredHook<NpcRelationshipCallback>>>,
}

impl Default for MockNpcSocialBridge {
    fn default() -> Self {
        Self {
            next_hook_id: AtomicU64::new(1),
            memory_flags: RwLock::new(BTreeMap::new()),
            reputations: RwLock::new(BTreeMap::new()),
            routine_hooks: RwLock::new(Vec::new()),
            relationship_hooks: RwLock::new(Vec::new()),
        }
    }
}

impl fmt::Debug for MockNpcSocialBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockNpcSocialBridge")
            .field("memory_flags", &read_lock(&self.memory_flags).len())
            .field("reputations", &read_lock(&self.reputations).len())
            .field("hook_count", &self.hook_count())
            .finish()
    }
}

impl MockNpcSocialBridge {
    /// Returns the total count of registered NPC Social hooks.
    #[must_use]
    pub fn hook_count(&self) -> usize {
        read_lock(&self.routine_hooks).len() + read_lock(&self.relationship_hooks).len()
    }

    /// Returns a snapshot of all villager memory flags.
    #[must_use]
    pub fn memory_flags_snapshot(&self) -> BTreeMap<(String, String), i64> {
        read_lock(&self.memory_flags).clone()
    }

    /// Returns a snapshot of all settlement reputations.
    #[must_use]
    pub fn reputations_snapshot(&self) -> BTreeMap<String, f32> {
        read_lock(&self.reputations).clone()
    }

    /// Dispatches a synthetic NPC routine event in priority order.
    pub fn trigger_routine(&self, event: &mut NpcRoutineEvent) -> HookControl {
        dispatch_mut_hooks(&self.routine_hooks, event, |cb, ev| cb(ev))
    }

    /// Dispatches a synthetic NPC relationship event in priority order.
    pub fn trigger_relationship(&self, event: &mut NpcRelationshipEvent) -> HookControl {
        dispatch_mut_hooks(&self.relationship_hooks, event, |cb, ev| cb(ev))
    }
}

impl FableNpcSocialBridge for MockNpcSocialBridge {
    fn get_memory_flag(&self, npc_id: &str, flag: &str) -> BridgeResult<Option<i64>> {
        validate_non_empty("npc_id", npc_id)?;
        validate_non_empty("flag", flag)?;
        Ok(read_lock(&self.memory_flags)
            .get(&(npc_id.to_owned(), flag.to_owned()))
            .copied())
    }

    fn set_memory_flag(&self, npc_id: &str, flag: &str, value: i64) -> BridgeResult<()> {
        validate_non_empty("npc_id", npc_id)?;
        validate_non_empty("flag", flag)?;
        write_lock(&self.memory_flags).insert((npc_id.to_owned(), flag.to_owned()), value);
        Ok(())
    }

    fn get_settlement_reputation(&self, settlement_id: &str) -> BridgeResult<f32> {
        validate_non_empty("settlement_id", settlement_id)?;
        Ok(read_lock(&self.reputations)
            .get(settlement_id)
            .copied()
            .unwrap_or(0.0))
    }

    fn set_settlement_reputation(&self, settlement_id: &str, reputation: f32) -> BridgeResult<()> {
        validate_non_empty("settlement_id", settlement_id)?;
        validate_finite("reputation", reputation)?;
        write_lock(&self.reputations).insert(settlement_id.to_owned(), reputation);
        Ok(())
    }

    fn register_routine_hook(
        &self,
        priority: i32,
        cb: NpcRoutineCallback,
    ) -> BridgeResult<CallbackHandle> {
        let seq = next_id(&self.next_hook_id);
        let handle = CallbackHandle(seq);
        write_lock(&self.routine_hooks).push(RegisteredHook {
            handle,
            priority,
            seq,
            callback: cb,
        });
        Ok(handle)
    }

    fn register_relationship_hook(
        &self,
        priority: i32,
        cb: NpcRelationshipCallback,
    ) -> BridgeResult<CallbackHandle> {
        let seq = next_id(&self.next_hook_id);
        let handle = CallbackHandle(seq);
        write_lock(&self.relationship_hooks).push(RegisteredHook {
            handle,
            priority,
            seq,
            callback: cb,
        });
        Ok(handle)
    }

    fn unregister_hook(&self, handle: CallbackHandle) -> BridgeResult<()> {
        if remove_hook_by_handle(&self.routine_hooks, handle)
            || remove_hook_by_handle(&self.relationship_hooks, handle)
        {
            return Ok(());
        }
        Err(BridgeError::UnknownHandle {
            kind: "npc_social_hook",
            handle: handle.raw(),
        })
    }
}

// ============================================================================
// MockCombatBridge
// ============================================================================

/// Deterministic in-memory mock implementation of [`FableCombatBridge`].
pub struct MockCombatBridge {
    next_hook_id: AtomicU64,
    weapon_stats: RwLock<BTreeMap<(String, String), f32>>,
    damage_hooks: RwLock<Vec<RegisteredHook<CombatDamageCallback>>>,
    spell_upgrade_hooks: RwLock<Vec<RegisteredHook<SpellUpgradeCallback>>>,
    finisher_hooks: RwLock<Vec<RegisteredHook<CombatFinisherCallback>>>,
    encounter_spawn_hooks: RwLock<Vec<RegisteredHook<EncounterSpawnCallback>>>,
}

impl Default for MockCombatBridge {
    fn default() -> Self {
        Self {
            next_hook_id: AtomicU64::new(1),
            weapon_stats: RwLock::new(BTreeMap::new()),
            damage_hooks: RwLock::new(Vec::new()),
            spell_upgrade_hooks: RwLock::new(Vec::new()),
            finisher_hooks: RwLock::new(Vec::new()),
            encounter_spawn_hooks: RwLock::new(Vec::new()),
        }
    }
}

impl fmt::Debug for MockCombatBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockCombatBridge")
            .field("weapon_stats", &read_lock(&self.weapon_stats).len())
            .field("hook_count", &self.hook_count())
            .finish()
    }
}

impl MockCombatBridge {
    /// Returns the total count of registered combat hooks across all 4 kinds.
    #[must_use]
    pub fn hook_count(&self) -> usize {
        read_lock(&self.damage_hooks).len()
            + read_lock(&self.spell_upgrade_hooks).len()
            + read_lock(&self.finisher_hooks).len()
            + read_lock(&self.encounter_spawn_hooks).len()
    }

    /// Returns a snapshot of all overridden weapon stats.
    #[must_use]
    pub fn weapon_stats_snapshot(&self) -> BTreeMap<(String, String), f32> {
        read_lock(&self.weapon_stats).clone()
    }

    /// Dispatches a synthetic combat damage event in priority order.
    pub fn trigger_damage(&self, event: &mut CombatDamageEvent) -> HookControl {
        dispatch_mut_hooks(&self.damage_hooks, event, |cb, ev| cb(ev))
    }

    /// Dispatches a synthetic Will spell upgrade event in priority order.
    pub fn trigger_spell_upgrade(&self, event: &mut SpellUpgradeEvent) -> HookControl {
        dispatch_mut_hooks(&self.spell_upgrade_hooks, event, |cb, ev| cb(ev))
    }

    /// Dispatches a synthetic combat finisher event in priority order.
    pub fn trigger_finisher(&self, event: &mut CombatFinisherEvent) -> HookControl {
        dispatch_mut_hooks(&self.finisher_hooks, event, |cb, ev| cb(ev))
    }

    /// Dispatches a synthetic encounter spawn event in priority order.
    pub fn trigger_encounter_spawn(&self, event: &mut EncounterSpawnEvent) -> HookControl {
        dispatch_mut_hooks(&self.encounter_spawn_hooks, event, |cb, ev| cb(ev))
    }
}

impl FableCombatBridge for MockCombatBridge {
    fn register_damage_hook(
        &self,
        priority: i32,
        cb: CombatDamageCallback,
    ) -> BridgeResult<CallbackHandle> {
        let seq = next_id(&self.next_hook_id);
        let handle = CallbackHandle(seq);
        write_lock(&self.damage_hooks).push(RegisteredHook {
            handle,
            priority,
            seq,
            callback: cb,
        });
        Ok(handle)
    }

    fn register_spell_upgrade_hook(
        &self,
        priority: i32,
        cb: SpellUpgradeCallback,
    ) -> BridgeResult<CallbackHandle> {
        let seq = next_id(&self.next_hook_id);
        let handle = CallbackHandle(seq);
        write_lock(&self.spell_upgrade_hooks).push(RegisteredHook {
            handle,
            priority,
            seq,
            callback: cb,
        });
        Ok(handle)
    }

    fn register_finisher_hook(
        &self,
        priority: i32,
        cb: CombatFinisherCallback,
    ) -> BridgeResult<CallbackHandle> {
        let seq = next_id(&self.next_hook_id);
        let handle = CallbackHandle(seq);
        write_lock(&self.finisher_hooks).push(RegisteredHook {
            handle,
            priority,
            seq,
            callback: cb,
        });
        Ok(handle)
    }

    fn override_weapon_stat(
        &self,
        weapon_id: &str,
        stat_name: &str,
        value: f32,
    ) -> BridgeResult<()> {
        validate_non_empty("weapon_id", weapon_id)?;
        validate_non_empty("stat_name", stat_name)?;
        validate_finite("value", value)?;
        write_lock(&self.weapon_stats).insert((weapon_id.to_owned(), stat_name.to_owned()), value);
        Ok(())
    }

    fn get_weapon_stat_override(
        &self,
        weapon_id: &str,
        stat_name: &str,
    ) -> BridgeResult<Option<f32>> {
        validate_non_empty("weapon_id", weapon_id)?;
        validate_non_empty("stat_name", stat_name)?;
        Ok(read_lock(&self.weapon_stats)
            .get(&(weapon_id.to_owned(), stat_name.to_owned()))
            .copied())
    }

    fn register_encounter_spawn_hook(
        &self,
        priority: i32,
        cb: EncounterSpawnCallback,
    ) -> BridgeResult<CallbackHandle> {
        let seq = next_id(&self.next_hook_id);
        let handle = CallbackHandle(seq);
        write_lock(&self.encounter_spawn_hooks).push(RegisteredHook {
            handle,
            priority,
            seq,
            callback: cb,
        });
        Ok(handle)
    }

    fn unregister_hook(&self, handle: CallbackHandle) -> BridgeResult<()> {
        if remove_hook_by_handle(&self.damage_hooks, handle)
            || remove_hook_by_handle(&self.spell_upgrade_hooks, handle)
            || remove_hook_by_handle(&self.finisher_hooks, handle)
            || remove_hook_by_handle(&self.encounter_spawn_hooks, handle)
        {
            return Ok(());
        }
        Err(BridgeError::UnknownHandle {
            kind: "combat_hook",
            handle: handle.raw(),
        })
    }
}

// ============================================================================
// MockWorldBridge
// ============================================================================

/// Deterministic in-memory mock implementation of [`FableWorldBridge`].
pub struct MockWorldBridge {
    next_hook_id: AtomicU64,
    next_audio_id: AtomicU64,
    quest_stages: RwLock<BTreeMap<String, i32>>,
    time_of_day: RwLock<Option<f32>>,
    weather: RwLock<Option<String>>,
    audio_overrides: RwLock<BTreeMap<OverrideHandle, (VPath, VPath)>>,
    quest_hooks: RwLock<Vec<RegisteredHook<QuestStageCallback>>>,
    demon_door_hooks: RwLock<Vec<RegisteredHook<DemonDoorCallback>>>,
    region_stream_hooks: RwLock<Vec<RegisteredHook<RegionStreamCallback>>>,
}

impl Default for MockWorldBridge {
    fn default() -> Self {
        Self {
            next_hook_id: AtomicU64::new(1),
            next_audio_id: AtomicU64::new(1),
            quest_stages: RwLock::new(BTreeMap::new()),
            time_of_day: RwLock::new(None),
            weather: RwLock::new(None),
            audio_overrides: RwLock::new(BTreeMap::new()),
            quest_hooks: RwLock::new(Vec::new()),
            demon_door_hooks: RwLock::new(Vec::new()),
            region_stream_hooks: RwLock::new(Vec::new()),
        }
    }
}

impl fmt::Debug for MockWorldBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockWorldBridge")
            .field("quest_stages", &read_lock(&self.quest_stages).len())
            .field("audio_overrides", &read_lock(&self.audio_overrides).len())
            .field("hook_count", &self.hook_count())
            .finish()
    }
}

impl MockWorldBridge {
    /// Returns the total count of registered world hooks across all 3 kinds.
    #[must_use]
    pub fn hook_count(&self) -> usize {
        read_lock(&self.quest_hooks).len()
            + read_lock(&self.demon_door_hooks).len()
            + read_lock(&self.region_stream_hooks).len()
    }

    /// Returns a snapshot of all quest stage values.
    #[must_use]
    pub fn quest_stages_snapshot(&self) -> BTreeMap<String, i32> {
        read_lock(&self.quest_stages).clone()
    }

    /// Returns a snapshot of all mounted audio overrides `(handle -> (cue_vpath, override_vpath))`.
    #[must_use]
    pub fn audio_overrides_snapshot(&self) -> BTreeMap<OverrideHandle, (VPath, VPath)> {
        read_lock(&self.audio_overrides).clone()
    }

    /// Resolves the most recently mounted active audio override for `cue_vpath`.
    #[must_use]
    pub fn resolve_audio_override(&self, cue_vpath: &VPath) -> Option<VPath> {
        read_lock(&self.audio_overrides)
            .values()
            .rev()
            .find(|(cue, _)| cue == cue_vpath)
            .map(|(_, target)| target.clone())
    }

    /// Dispatches a synthetic quest stage transition event outside all locks.
    pub fn trigger_quest_stage_changed(&self, event: &QuestStageEvent) -> HookControl {
        dispatch_ref_hooks(&self.quest_hooks, event, |cb, ev| cb(ev))
    }

    /// Dispatches a synthetic Demon Door event outside all locks.
    pub fn trigger_demon_door(&self, event: &mut DemonDoorEvent) -> HookControl {
        dispatch_mut_hooks(&self.demon_door_hooks, event, |cb, ev| cb(ev))
    }

    /// Dispatches a synthetic region stream event outside all locks.
    pub fn trigger_region_stream(&self, event: &RegionStreamEvent) -> HookControl {
        dispatch_ref_hooks(&self.region_stream_hooks, event, |cb, ev| cb(ev))
    }
}

impl FableWorldBridge for MockWorldBridge {
    fn get_quest_stage(&self, quest_id: &str) -> BridgeResult<Option<i32>> {
        validate_non_empty("quest_id", quest_id)?;
        Ok(read_lock(&self.quest_stages).get(quest_id).copied())
    }

    fn set_quest_stage(&self, quest_id: &str, stage: i32) -> BridgeResult<()> {
        validate_non_empty("quest_id", quest_id)?;
        let previous_stage = {
            let mut stages = write_lock(&self.quest_stages);
            stages.insert(quest_id.to_owned(), stage)
        };
        let event = QuestStageEvent {
            quest_id: quest_id.to_owned(),
            previous_stage,
            new_stage: stage,
        };
        // Dispatch after releasing `quest_stages` write lock so callbacks can read/write safely.
        let _ = self.trigger_quest_stage_changed(&event);
        Ok(())
    }

    fn register_quest_stage_hook(
        &self,
        priority: i32,
        cb: QuestStageCallback,
    ) -> BridgeResult<CallbackHandle> {
        let seq = next_id(&self.next_hook_id);
        let handle = CallbackHandle(seq);
        write_lock(&self.quest_hooks).push(RegisteredHook {
            handle,
            priority,
            seq,
            callback: cb,
        });
        Ok(handle)
    }

    fn register_demon_door_hook(
        &self,
        priority: i32,
        cb: DemonDoorCallback,
    ) -> BridgeResult<CallbackHandle> {
        let seq = next_id(&self.next_hook_id);
        let handle = CallbackHandle(seq);
        write_lock(&self.demon_door_hooks).push(RegisteredHook {
            handle,
            priority,
            seq,
            callback: cb,
        });
        Ok(handle)
    }

    fn set_time_of_day(&self, hours_0_to_24: f32) -> BridgeResult<()> {
        validate_finite("hours_0_to_24", hours_0_to_24)?;
        if !(0.0..=24.0).contains(&hours_0_to_24) {
            return Err(BridgeError::InvalidArgument {
                param: "hours_0_to_24",
                reason: format!("time of day {hours_0_to_24} must be within 0.0..=24.0"),
            });
        }
        *write_lock(&self.time_of_day) = Some(hours_0_to_24);
        Ok(())
    }

    fn time_of_day(&self) -> BridgeResult<Option<f32>> {
        Ok(*read_lock(&self.time_of_day))
    }

    fn set_weather_override(&self, weather_id: Option<&str>) -> BridgeResult<()> {
        if let Some(id) = weather_id {
            validate_non_empty("weather_id", id)?;
            *write_lock(&self.weather) = Some(id.to_owned());
        } else {
            *write_lock(&self.weather) = None;
        }
        Ok(())
    }

    fn weather_override(&self) -> BridgeResult<Option<String>> {
        Ok(read_lock(&self.weather).clone())
    }

    fn register_region_stream_hook(
        &self,
        priority: i32,
        cb: RegionStreamCallback,
    ) -> BridgeResult<CallbackHandle> {
        let seq = next_id(&self.next_hook_id);
        let handle = CallbackHandle(seq);
        write_lock(&self.region_stream_hooks).push(RegisteredHook {
            handle,
            priority,
            seq,
            callback: cb,
        });
        Ok(handle)
    }

    fn mount_audio_override(
        &self,
        cue_vpath: &VPath,
        override_vpath: &VPath,
    ) -> BridgeResult<OverrideHandle> {
        let handle = OverrideHandle(next_id(&self.next_audio_id));
        write_lock(&self.audio_overrides)
            .insert(handle, (cue_vpath.clone(), override_vpath.clone()));
        Ok(handle)
    }

    fn unmount_audio_override(&self, handle: OverrideHandle) -> BridgeResult<()> {
        if write_lock(&self.audio_overrides).remove(&handle).is_some() {
            Ok(())
        } else {
            Err(BridgeError::UnknownHandle {
                kind: "audio_override",
                handle: handle.raw(),
            })
        }
    }

    fn unregister_hook(&self, handle: CallbackHandle) -> BridgeResult<()> {
        if remove_hook_by_handle(&self.quest_hooks, handle)
            || remove_hook_by_handle(&self.demon_door_hooks, handle)
            || remove_hook_by_handle(&self.region_stream_hooks, handle)
        {
            return Ok(());
        }
        Err(BridgeError::UnknownHandle {
            kind: "world_hook",
            handle: handle.raw(),
        })
    }
}

// ============================================================================
// MockEngineBridge
// ============================================================================

/// Record of an active virtual asset override mounted on [`MockEngineBridge`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountedOverride {
    /// Handle returned by [`EngineBridge::mount_virtual_override`].
    pub handle: OverrideHandle,
    /// Normalized virtual asset path being overridden.
    pub vpath: VPath,
    /// File or memory source serving the override bytes.
    pub source: OverrideSource,
}

struct RegisteredEngineCallback {
    handle: CallbackHandle,
    hook_point: HookPoint,
    priority: i32,
    seq: u64,
    callback: CallbackFn,
}

/// Deterministic, thread-safe in-memory [`EngineBridge`] + [`FableRpgBridge`] implementation
/// for headless CI, `fablex-scene` / `fablex-script` orchestration tests, and mod unit tests.
pub struct MockEngineBridge {
    build_info: RwLock<GameBuildInfo>,
    next_override_id: AtomicU64,
    next_callback_id: AtomicU64,
    overrides: RwLock<BTreeMap<OverrideHandle, MountedOverride>>,
    signatures: RwLock<HashMap<BytePattern, usize>>,
    callbacks: RwLock<Vec<RegisteredEngineCallback>>,
    fail_mounts: AtomicBool,
    rpg_bridge_available: AtomicBool,
    domain_enabled: [AtomicBool; 6],
    character: MockCharacterBridge,
    ui: MockUiBridge,
    economy: MockEconomyBridge,
    npc_social: MockNpcSocialBridge,
    combat: MockCombatBridge,
    world: MockWorldBridge,
    gameplay: Option<InMemoryGameplayBridge>,
    content: Option<crate::content::MockContentBridge>,
    cosave_isolation: AtomicBool,
    capabilities: RwLock<CapabilitySet>,
    live_actors: RwLock<Option<Vec<PersistentActorId>>>,
    actors: Option<crate::mock_actors::MockActorWorld>,
    mock_actuators: RwLock<MockActuatorState>,
}

/// In-memory state for mock-backed actuators (`F-75`).
#[derive(Debug, Default)]
pub struct MockActuatorState {
    /// Whether extended mock-only actuators (`SetNpcAttitude`, `PlayStockEmote`,
    /// `RegisterInteractPrompt`, vanilla `SetWorldFlag`) are active.
    pub extended_enabled: bool,
    /// NPC attitudes set via `SetNpcAttitude`.
    pub npc_attitudes: BTreeMap<String, f64>,
    /// Stock emotes triggered via `PlayStockEmote`: `(mod_id, actor_json, emote_id)`.
    pub emotes_played: Vec<(String, String, String)>,
    /// Vanilla world flags set via `SetWorldFlag` (`fable:*`).
    pub vanilla_flags: BTreeMap<String, serde_json::Value>,
    /// Interaction prompts registered via `RegisterInteractPrompt`: `target_id -> (mod_id, label)`.
    pub interact_prompts: BTreeMap<String, (String, String)>,
}

impl Default for MockEngineBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for MockEngineBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockEngineBridge")
            .field("build_info", &*read_lock(&self.build_info))
            .field("overrides", &read_lock(&self.overrides).len())
            .field("signatures", &read_lock(&self.signatures).len())
            .field("callbacks", &read_lock(&self.callbacks).len())
            .field("fail_mounts", &self.fail_mounts.load(Ordering::Acquire))
            .field(
                "rpg_bridge_available",
                &self.rpg_bridge_available.load(Ordering::Acquire),
            )
            .field("domains", &self.availability_matrix())
            .finish()
    }
}

fn domain_index(domain: DomainId) -> usize {
    match domain {
        DomainId::Character => 0,
        DomainId::Ui => 1,
        DomainId::Economy => 2,
        DomainId::NpcSocial => 3,
        DomainId::Combat => 4,
        DomainId::World => 5,
    }
}

impl MockEngineBridge {
    /// Creates a new [`MockEngineBridge`] with default build info, zero mounts/signatures,
    /// `rpg_bridge_available = true`, and all six domains initially disabled (`false`).
    #[must_use]
    pub fn new() -> Self {
        Self {
            build_info: RwLock::new(GameBuildInfo::default()),
            next_override_id: AtomicU64::new(1),
            next_callback_id: AtomicU64::new(1),
            overrides: RwLock::new(BTreeMap::new()),
            signatures: RwLock::new(HashMap::new()),
            callbacks: RwLock::new(Vec::new()),
            fail_mounts: AtomicBool::new(false),
            rpg_bridge_available: AtomicBool::new(true),
            domain_enabled: [
                AtomicBool::new(false),
                AtomicBool::new(false),
                AtomicBool::new(false),
                AtomicBool::new(false),
                AtomicBool::new(false),
                AtomicBool::new(false),
            ],
            character: MockCharacterBridge::default(),
            ui: MockUiBridge::default(),
            economy: MockEconomyBridge::default(),
            npc_social: MockNpcSocialBridge::default(),
            combat: MockCombatBridge::default(),
            world: MockWorldBridge::default(),
            gameplay: None,
            content: None,
            cosave_isolation: AtomicBool::new(false),
            capabilities: RwLock::new(CapabilitySet::new()),
            live_actors: RwLock::new(None),
            actors: None,
            mock_actuators: RwLock::new(MockActuatorState::default()),
        }
    }

    /// Capabilities the mock actor world switches on ([`Self::with_mock_actors`]).
    pub const ACTOR_CAPABILITIES: [&'static str; 5] = [
        "actors.identity",
        "actors.enumerate",
        "actors.events",
        "bodies.assign",
        "morphs.apply",
    ];

    /// Attaches a scriptable [`crate::MockActorWorld`] and reports the actor capabilities
    /// ([`Self::ACTOR_CAPABILITIES`]) as live.
    #[must_use]
    pub fn with_mock_actors(mut self) -> Self {
        self.actors = Some(crate::mock_actors::MockActorWorld::new());
        let mut caps = self.capabilities();
        for name in Self::ACTOR_CAPABILITIES {
            caps.insert(name);
        }
        self.set_capabilities(caps);
        self
    }

    /// The mock actor world, if attached.
    #[must_use]
    pub fn mock_actors(&self) -> Option<&crate::mock_actors::MockActorWorld> {
        self.actors.as_ref()
    }

    /// Reports `names` as live engine-side capabilities (see [`EngineBridge::capabilities`]).
    #[must_use]
    pub fn with_capabilities<I, S>(self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.set_capabilities(names.into_iter().collect());
        self
    }

    /// Replaces the reported capability set at runtime.
    pub fn set_capabilities(&self, caps: CapabilitySet) {
        *write_lock(&self.capabilities) = caps;
    }

    /// Sets what [`EngineBridge::live_actor_ids`] returns (`None`: cannot enumerate).
    pub fn set_live_actor_ids(&self, ids: Option<Vec<PersistentActorId>>) {
        *write_lock(&self.live_actors) = ids;
    }

    /// Attaches an [`InMemoryGameplayBridge`] backed by the placeholder ID tables, so
    /// [`EngineBridge::query_gameplay`] returns `Some`, and advertises gameplay actuator
    /// capabilities (`actuator.adjust_gold`, `actuator.spawn_item`, `actuator.modify_stat`).
    #[must_use]
    pub fn with_mock_gameplay(mut self) -> Self {
        self.gameplay = Some(InMemoryGameplayBridge::new());
        let mut caps = read_lock(&self.capabilities).clone();
        caps.insert(crate::actuators::ActuatorKind::AdjustGold.capability_name());
        caps.insert(crate::actuators::ActuatorKind::SpawnItem.capability_name());
        caps.insert(crate::actuators::ActuatorKind::ModifyStat.capability_name());
        self.set_capabilities(caps);
        self
    }

    /// Enables all eight mock actuators (`F-75`), attaching mock gameplay if absent and
    /// advertising every `actuator.*` capability as live.
    #[must_use]
    pub fn with_mock_actuators(mut self) -> Self {
        if self.gameplay.is_none() {
            self.gameplay = Some(InMemoryGameplayBridge::new());
        }
        write_lock(&self.mock_actuators).extended_enabled = true;
        let mut caps = read_lock(&self.capabilities).clone();
        for kind in crate::actuators::ActuatorKind::ALL {
            caps.insert(kind.capability_name());
        }
        self.set_capabilities(caps);
        self
    }

    /// Returns a snapshot of NPC attitudes recorded via `SetNpcAttitude`.
    #[must_use]
    pub fn mock_npc_attitudes(&self) -> BTreeMap<String, f64> {
        read_lock(&self.mock_actuators).npc_attitudes.clone()
    }

    /// Returns emotes recorded via `PlayStockEmote`.
    #[must_use]
    pub fn mock_emotes_played(&self) -> Vec<(String, String, String)> {
        read_lock(&self.mock_actuators).emotes_played.clone()
    }

    /// Returns vanilla world flags recorded via `SetWorldFlag`.
    #[must_use]
    pub fn mock_vanilla_flags(&self) -> BTreeMap<String, serde_json::Value> {
        read_lock(&self.mock_actuators).vanilla_flags.clone()
    }

    /// Returns interaction prompts recorded via `RegisterInteractPrompt`.
    #[must_use]
    pub fn mock_interact_prompts(&self) -> BTreeMap<String, (String, String)> {
        read_lock(&self.mock_actuators).interact_prompts.clone()
    }

    /// Attaches a [`crate::content::MockContentBridge`] so [`EngineBridge::query_content`]
    /// returns `Some` and capability `content.items` is reported. New items become known to
    /// the mock gameplay bridge, so attach that too for `fablex.inventory` to see them.
    #[must_use]
    pub fn with_mock_content(mut self) -> Self {
        self.content = Some(crate::content::MockContentBridge::new());
        let mut caps = read_lock(&self.capabilities).clone();
        caps.insert(crate::content::CAPABILITY_CONTENT_ITEMS);
        self.set_capabilities(caps);
        self
    }

    /// Enables the mock [`crate::content::PersistenceBridge`] (backed by the attached
    /// [`InMemoryGameplayBridge`]) and reports capability `cosave.isolation`.
    #[must_use]
    pub fn with_cosave_isolation(self) -> Self {
        self.set_cosave_isolation(true);
        self
    }

    /// Toggles capability `cosave.isolation` and [`EngineBridge::query_persistence`] at runtime.
    pub fn set_cosave_isolation(&self, enabled: bool) {
        self.cosave_isolation.store(enabled, Ordering::Release);
        let mut caps = read_lock(&self.capabilities).clone();
        if enabled {
            caps.insert(crate::content::CAPABILITY_COSAVE_ISOLATION);
        } else {
            caps.remove(crate::content::CAPABILITY_COSAVE_ISOLATION);
        }
        self.set_capabilities(caps);
    }

    /// Direct typed accessor for the mock content bridge, if attached.
    #[must_use]
    pub fn mock_content(&self) -> Option<&crate::content::MockContentBridge> {
        self.content.as_ref()
    }

    /// Direct typed accessor for the in-memory gameplay bridge, if attached.
    #[must_use]
    pub fn mock_gameplay(&self) -> Option<&InMemoryGameplayBridge> {
        self.gameplay.as_ref()
    }

    /// Configures custom [`GameBuildInfo`].
    #[must_use]
    pub fn with_build_info(self, info: GameBuildInfo) -> Self {
        *write_lock(&self.build_info) = info;
        self
    }

    /// Pre-registers a resolved signature pattern returning `addr`.
    #[must_use]
    pub fn with_signature(self, pattern: BytePattern, addr: usize) -> Self {
        write_lock(&self.signatures).insert(pattern, addr);
        self
    }

    /// Parses `pattern` and pre-registers it returning `addr`.
    pub fn with_signature_str(self, pattern: &str, addr: usize) -> BridgeResult<Self> {
        let parsed = BytePattern::parse(pattern)?;
        Ok(self.with_signature(parsed, addr))
    }

    /// Enables all six `0.x-experimental` mock RPG domains.
    #[must_use]
    pub fn with_all_mock_domains(self) -> Self {
        for flag in &self.domain_enabled {
            flag.store(true, Ordering::Release);
        }
        self
    }

    /// Enables or disables a single RPG domain (accepts [`DomainId`] or [`fablex_abi::FablexDomainId`]).
    #[must_use]
    pub fn with_domain_enabled(self, domain: impl Into<DomainId>, enabled: bool) -> Self {
        self.set_domain_enabled(domain, enabled);
        self
    }

    /// Controls whether [`EngineBridge::query_rpg_domain`] returns `Some(self)` or `None`.
    #[must_use]
    pub fn with_rpg_bridge_available(self, available: bool) -> Self {
        self.set_rpg_bridge_available(available);
        self
    }

    /// Configures simulated mount failures ([`BridgeError::MountFailed`]) for rollback testing.
    #[must_use]
    pub fn with_fail_mounts(self, fail: bool) -> Self {
        self.set_fail_mounts(fail);
        self
    }

    /// Enables or disables the mock UI overlay (`false` triggers safe-mode `FX-E310`).
    #[must_use]
    pub fn with_overlay_enabled(self, enabled: bool) -> Self {
        self.set_overlay_enabled(enabled);
        self
    }

    /// Runtime toggle for enabling or disabling an individual RPG domain.
    pub fn set_domain_enabled(&self, domain: impl Into<DomainId>, enabled: bool) {
        self.domain_enabled[domain_index(domain.into())].store(enabled, Ordering::Release);
    }

    /// Runtime toggle controlling whether [`EngineBridge::query_rpg_domain`] returns `Some` or `None`.
    pub fn set_rpg_bridge_available(&self, available: bool) {
        self.rpg_bridge_available
            .store(available, Ordering::Release);
    }

    /// Runtime toggle for simulating [`BridgeError::MountFailed`].
    pub fn set_fail_mounts(&self, fail: bool) {
        self.fail_mounts.store(fail, Ordering::Release);
    }

    /// Runtime toggle for the mock UI overlay (`false` triggers `FX-E310`).
    pub fn set_overlay_enabled(&self, enabled: bool) {
        self.ui.set_overlay_enabled(enabled);
    }

    /// Dynamically registers a signature resolution entry.
    pub fn register_signature(&self, pattern: BytePattern, addr: usize) {
        write_lock(&self.signatures).insert(pattern, addr);
    }

    /// Removes a previously registered signature resolution entry.
    pub fn clear_signature(&self, pattern: &BytePattern) -> Option<usize> {
        write_lock(&self.signatures).remove(pattern)
    }

    /// Returns all currently mounted virtual overrides in deterministic mount order.
    #[must_use]
    pub fn mounted_overrides(&self) -> Vec<MountedOverride> {
        read_lock(&self.overrides).values().cloned().collect()
    }

    /// Resolves the active override for `vpath` (ASCII case-insensitively), returning the
    /// most recently mounted layer. Unmounting the top layer exposes earlier overrides cleanly.
    #[must_use]
    pub fn resolve_override(&self, vpath: &VPath) -> Option<OverrideSource> {
        read_lock(&self.overrides)
            .values()
            .rev()
            .find(|entry| &entry.vpath == vpath)
            .map(|entry| entry.source.clone())
    }

    /// Dispatches `hook_point` to all registered callbacks in ascending `(priority, seq)` order
    /// using deadlock-free snapshot-before-invoke semantics.
    pub fn trigger_hook(&self, hook_point: HookPoint, ctx: &mut HookContext) -> HookControl {
        let snapshot: Vec<CallbackFn> = {
            let guard = read_lock(&self.callbacks);
            let mut matching: Vec<(i32, u64, CallbackFn)> = guard
                .iter()
                .filter(|c| c.hook_point == hook_point)
                .map(|c| (c.priority, c.seq, c.callback.clone()))
                .collect();
            matching.sort_by_key(|(prio, seq, _)| (*prio, *seq));
            matching.into_iter().map(|(_, _, cb)| cb).collect()
        };

        for cb in snapshot {
            match cb(ctx) {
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

    /// Returns the number of registered callbacks for a specific `hook_point`.
    #[must_use]
    pub fn registered_callback_count(&self, hook_point: &HookPoint) -> usize {
        read_lock(&self.callbacks)
            .iter()
            .filter(|c| &c.hook_point == hook_point)
            .count()
    }

    /// Returns the total number of registered engine callbacks across all hook points.
    #[must_use]
    pub fn total_callback_count(&self) -> usize {
        read_lock(&self.callbacks).len()
    }

    /// Direct typed accessor for the mock Character domain.
    #[must_use]
    pub fn mock_character(&self) -> &MockCharacterBridge {
        &self.character
    }

    /// Direct typed accessor for the mock UI domain.
    #[must_use]
    pub fn mock_ui(&self) -> &MockUiBridge {
        &self.ui
    }

    /// Direct typed accessor for the mock Economy domain.
    #[must_use]
    pub fn mock_economy(&self) -> &MockEconomyBridge {
        &self.economy
    }

    /// Direct typed accessor for the mock NPC Social domain.
    #[must_use]
    pub fn mock_npc_social(&self) -> &MockNpcSocialBridge {
        &self.npc_social
    }

    /// Direct typed accessor for the mock Combat domain.
    #[must_use]
    pub fn mock_combat(&self) -> &MockCombatBridge {
        &self.combat
    }

    /// Direct typed accessor for the mock World domain.
    #[must_use]
    pub fn mock_world(&self) -> &MockWorldBridge {
        &self.world
    }
}

impl EngineBridge for MockEngineBridge {
    fn build_info(&self) -> GameBuildInfo {
        read_lock(&self.build_info).clone()
    }

    fn mount_virtual_override(
        &self,
        vpath: &VPath,
        source: OverrideSource,
    ) -> BridgeResult<OverrideHandle> {
        if self.fail_mounts.load(Ordering::Acquire) {
            return Err(BridgeError::MountFailed {
                vpath: vpath.to_string(),
                reason: "simulated mount failure enabled on MockEngineBridge".to_owned(),
            });
        }
        let handle = OverrideHandle(next_id(&self.next_override_id));
        write_lock(&self.overrides).insert(
            handle,
            MountedOverride {
                handle,
                vpath: vpath.clone(),
                source,
            },
        );
        Ok(handle)
    }

    fn unmount_virtual_override(&self, handle: OverrideHandle) -> BridgeResult<()> {
        if write_lock(&self.overrides).remove(&handle).is_some() {
            Ok(())
        } else {
            Err(BridgeError::UnknownHandle {
                kind: "override",
                handle: handle.raw(),
            })
        }
    }

    fn resolve_signature(&self, pattern: &BytePattern) -> BridgeResult<usize> {
        read_lock(&self.signatures)
            .get(pattern)
            .copied()
            .ok_or_else(|| BridgeError::SignatureUnresolved {
                pattern: pattern.to_string(),
            })
    }

    fn register_callback(
        &self,
        hook_point: HookPoint,
        priority: i32,
        cb: CallbackFn,
    ) -> BridgeResult<CallbackHandle> {
        let seq = next_id(&self.next_callback_id);
        let handle = CallbackHandle(seq);
        write_lock(&self.callbacks).push(RegisteredEngineCallback {
            handle,
            hook_point,
            priority,
            seq,
            callback: cb,
        });
        Ok(handle)
    }

    fn unregister_callback(&self, handle: CallbackHandle) -> BridgeResult<()> {
        let mut guard = write_lock(&self.callbacks);
        let before = guard.len();
        guard.retain(|c| c.handle != handle);
        if guard.len() != before {
            Ok(())
        } else {
            Err(BridgeError::UnknownHandle {
                kind: "callback",
                handle: handle.raw(),
            })
        }
    }

    fn query_rpg_domain(&self) -> Option<&dyn FableRpgBridge> {
        if self.rpg_bridge_available.load(Ordering::Acquire) {
            Some(self)
        } else {
            None
        }
    }

    fn query_gameplay(&self) -> Option<&dyn GameplayBridge> {
        self.gameplay.as_ref().map(|g| g as &dyn GameplayBridge)
    }

    fn query_content(&self) -> Option<&dyn crate::content::ContentBridge> {
        self.content
            .as_ref()
            .map(|_| self as &dyn crate::content::ContentBridge)
    }

    fn query_persistence(&self) -> Option<&dyn crate::content::PersistenceBridge> {
        if self.cosave_isolation.load(Ordering::Acquire) {
            self.gameplay
                .as_ref()
                .map(|g| g as &dyn crate::content::PersistenceBridge)
        } else {
            None
        }
    }

    fn capabilities(&self) -> CapabilitySet {
        read_lock(&self.capabilities).clone()
    }

    fn live_actor_ids(&self) -> Option<Vec<PersistentActorId>> {
        // An explicit list set by a test wins over the mock actor world.
        read_lock(&self.live_actors).clone().or_else(|| {
            self.actors
                .as_ref()
                .and_then(crate::actors::ActorWorld::live_actor_ids)
        })
    }

    fn actor_world(&self) -> Option<&dyn crate::actors::ActorWorld> {
        self.actors
            .as_ref()
            .map(|w| w as &dyn crate::actors::ActorWorld)
    }

    fn query_actuators(&self) -> Option<&dyn crate::actuators::ActuatorBridge> {
        if self.gameplay.is_some() || read_lock(&self.mock_actuators).extended_enabled {
            Some(self)
        } else {
            None
        }
    }
}

impl crate::actuators::ActuatorBridge for MockEngineBridge {
    fn supported_actuators(&self) -> Vec<crate::actuators::ActuatorKind> {
        use crate::actuators::ActuatorKind;
        let mut out = Vec::new();
        if self.gameplay.is_some() {
            out.push(ActuatorKind::AdjustGold);
            out.push(ActuatorKind::SpawnItem);
            out.push(ActuatorKind::ModifyStat);
        }
        if read_lock(&self.mock_actuators).extended_enabled {
            out.push(ActuatorKind::SetNpcAttitude);
            out.push(ActuatorKind::ShowToast);
            out.push(ActuatorKind::PlayStockEmote);
            out.push(ActuatorKind::SetWorldFlag);
            out.push(ActuatorKind::RegisterInteractPrompt);
        }
        out
    }

    fn execute_actuator(
        &self,
        mod_id: &str,
        kind: crate::actuators::ActuatorKind,
        args: &serde_json::Value,
    ) -> BridgeResult<serde_json::Value> {
        use crate::actuators::{adjust_gold_result, ActuatorKind};
        match kind {
            ActuatorKind::AdjustGold => {
                let gp =
                    self.gameplay
                        .as_ref()
                        .ok_or_else(|| BridgeError::GameplayUnavailable {
                            feature: "actuator.adjust_gold",
                            reason: "mock gameplay not attached".to_owned(),
                        })?;
                let amount = args
                    .get("amount")
                    .and_then(serde_json::Value::as_i64)
                    .ok_or_else(|| BridgeError::InvalidArgument {
                        param: "amount",
                        reason: "expected integer".to_owned(),
                    })?;
                let balance = if amount > 0 {
                    gp.add_item("fable:gold", u32::try_from(amount).unwrap_or(u32::MAX))?
                } else {
                    gp.remove_item(
                        "fable:gold",
                        u32::try_from(amount.unsigned_abs()).unwrap_or(u32::MAX),
                    )?
                };
                Ok(adjust_gold_result(amount, balance))
            }
            ActuatorKind::SpawnItem => {
                let gp =
                    self.gameplay
                        .as_ref()
                        .ok_or_else(|| BridgeError::GameplayUnavailable {
                            feature: "actuator.spawn_item",
                            reason: "mock gameplay not attached".to_owned(),
                        })?;
                let item_id = args
                    .get("item_id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let count = args
                    .get("count")
                    .and_then(serde_json::Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(1);
                let total = gp.add_item(item_id, count)?;
                Ok(serde_json::json!({ "item_id": item_id, "added": count, "total": total }))
            }
            ActuatorKind::ModifyStat => {
                let gp =
                    self.gameplay
                        .as_ref()
                        .ok_or_else(|| BridgeError::GameplayUnavailable {
                            feature: "actuator.modify_stat",
                            reason: "mock gameplay not attached".to_owned(),
                        })?;
                let stat_id = args
                    .get("stat_id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let value = args
                    .get("value")
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or(0.0);
                gp.set_stat(stat_id, value)?;
                Ok(serde_json::json!({ "stat_id": stat_id, "value": value }))
            }
            ActuatorKind::SetNpcAttitude => {
                let mut st = write_lock(&self.mock_actuators);
                if !st.extended_enabled {
                    return Err(BridgeError::GameplayUnavailable {
                        feature: "actuator.set_npc_attitude",
                        reason: "SetNpcAttitude not wired on this build".to_owned(),
                    });
                }
                let npc = args["npc_id"].as_str().unwrap_or_default().to_owned();
                let attitude = args["attitude"].as_f64().unwrap_or(0.0);
                st.npc_attitudes.insert(npc.clone(), attitude);
                Ok(serde_json::json!({ "npc_id": npc, "attitude": attitude }))
            }
            ActuatorKind::ShowToast => Ok(serde_json::json!({
                "shown": true,
                "message": args.get("message").and_then(serde_json::Value::as_str).unwrap_or("")
            })),
            ActuatorKind::PlayStockEmote => {
                let mut st = write_lock(&self.mock_actuators);
                if !st.extended_enabled {
                    return Err(BridgeError::GameplayUnavailable {
                        feature: "actuator.play_stock_emote",
                        reason: "PlayStockEmote not wired on this build".to_owned(),
                    });
                }
                let actor = args["actor"].to_string();
                let emote = args["emote_id"].as_str().unwrap_or_default().to_owned();
                st.emotes_played
                    .push((mod_id.to_owned(), actor.clone(), emote.clone()));
                Ok(serde_json::json!({ "actor": args["actor"], "emote_id": emote }))
            }
            ActuatorKind::SetWorldFlag => {
                let mut st = write_lock(&self.mock_actuators);
                if !st.extended_enabled {
                    return Err(BridgeError::GameplayUnavailable {
                        feature: "actuator.set_world_flag",
                        reason: "vanilla SetWorldFlag not wired on this build".to_owned(),
                    });
                }
                let flag = args["flag"].as_str().unwrap_or_default().to_owned();
                let value = args["value"].clone();
                st.vanilla_flags.insert(flag.clone(), value.clone());
                Ok(serde_json::json!({ "flag": flag, "value": value }))
            }
            ActuatorKind::RegisterInteractPrompt => {
                let mut st = write_lock(&self.mock_actuators);
                if !st.extended_enabled {
                    return Err(BridgeError::GameplayUnavailable {
                        feature: "actuator.register_interact_prompt",
                        reason: "RegisterInteractPrompt not wired on this build".to_owned(),
                    });
                }
                let target = args["target_id"].as_str().unwrap_or_default().to_owned();
                let label = args["label"].as_str().unwrap_or_default().to_owned();
                st.interact_prompts
                    .insert(target.clone(), (mod_id.to_owned(), label.clone()));
                Ok(serde_json::json!({ "target_id": target, "label": label }))
            }
        }
    }
}

impl FableRpgBridge for MockEngineBridge {
    fn character(&self) -> Option<&dyn FableCharacterBridge> {
        self.domain_enabled[domain_index(DomainId::Character)]
            .load(Ordering::Acquire)
            .then_some(&self.character as &dyn FableCharacterBridge)
    }

    fn ui(&self) -> Option<&dyn FableUiBridge> {
        self.domain_enabled[domain_index(DomainId::Ui)]
            .load(Ordering::Acquire)
            .then_some(&self.ui as &dyn FableUiBridge)
    }

    fn economy(&self) -> Option<&dyn FableEconomyBridge> {
        self.domain_enabled[domain_index(DomainId::Economy)]
            .load(Ordering::Acquire)
            .then_some(&self.economy as &dyn FableEconomyBridge)
    }

    fn npc_social(&self) -> Option<&dyn FableNpcSocialBridge> {
        self.domain_enabled[domain_index(DomainId::NpcSocial)]
            .load(Ordering::Acquire)
            .then_some(&self.npc_social as &dyn FableNpcSocialBridge)
    }

    fn combat(&self) -> Option<&dyn FableCombatBridge> {
        self.domain_enabled[domain_index(DomainId::Combat)]
            .load(Ordering::Acquire)
            .then_some(&self.combat as &dyn FableCombatBridge)
    }

    fn world(&self) -> Option<&dyn FableWorldBridge> {
        self.domain_enabled[domain_index(DomainId::World)]
            .load(Ordering::Acquire)
            .then_some(&self.world as &dyn FableWorldBridge)
    }
}

/// Records what lease effects would do in game: which actors have paused AI and which
/// equipment slots are hidden (with intent). Inventory is never touched, matching the engine
/// contract.
#[derive(Debug, Default)]
pub struct MockLeaseEffects {
    paused: RwLock<std::collections::BTreeSet<PersistentActorId>>,
    hidden: RwLock<BTreeMap<(PersistentActorId, String), crate::leases::HideIntent>>,
    fail_next: AtomicBool,
}

impl MockLeaseEffects {
    /// A backend with nothing paused or hidden.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// `true` while `actor`'s AI is paused.
    #[must_use]
    pub fn is_ai_paused(&self, actor: PersistentActorId) -> bool {
        read_lock(&self.paused).contains(&actor)
    }

    /// Hidden slots of `actor` and why, sorted by slot.
    #[must_use]
    pub fn hidden_slots(
        &self,
        actor: PersistentActorId,
    ) -> Vec<(String, crate::leases::HideIntent)> {
        read_lock(&self.hidden)
            .iter()
            .filter(|((a, _), _)| *a == actor)
            .map(|((_, s), i)| (s.clone(), *i))
            .collect()
    }

    /// Makes the next effect call fail (to test rollback).
    pub fn fail_next(&self) {
        self.fail_next.store(true, Ordering::SeqCst);
    }

    fn check_fail(&self) -> Result<(), String> {
        if self.fail_next.swap(false, Ordering::SeqCst) {
            Err("mock: effect failed on request".to_owned())
        } else {
            Ok(())
        }
    }
}

impl crate::leases::LeaseEffects for MockLeaseEffects {
    fn set_ai_paused(&self, actor: PersistentActorId, paused: bool) -> Result<(), String> {
        self.check_fail()?;
        let mut set = write_lock(&self.paused);
        if paused {
            set.insert(actor);
        } else {
            set.remove(&actor);
        }
        Ok(())
    }

    fn set_equipment_hidden(
        &self,
        actor: PersistentActorId,
        slot: &str,
        intent: crate::leases::HideIntent,
        hidden: bool,
    ) -> Result<(), String> {
        self.check_fail()?;
        let mut map = write_lock(&self.hidden);
        if hidden {
            map.insert((actor, slot.to_owned()), intent);
        } else {
            map.remove(&(actor, slot.to_owned()));
        }
        Ok(())
    }
}

impl crate::content::ContentBridge for MockEngineBridge {
    fn item_id_range(&self) -> crate::content::RawIdRange {
        crate::content::PLACEHOLDER_CONTENT_RANGE
    }

    fn item_raw_id(&self, id: &str) -> Option<u32> {
        self.content
            .as_ref()
            .and_then(|c| c.raw_of(id, self.gameplay.as_ref()))
    }

    fn register_items(&self, items: &[crate::content::ItemRegistration]) -> Vec<BridgeResult<()>> {
        match &self.content {
            Some(c) => c.register(items, self.gameplay.as_ref()),
            None => items
                .iter()
                .map(|_| {
                    Err(BridgeError::GameplayUnavailable {
                        feature: "content.items",
                        reason: "the mock has no content bridge attached".to_owned(),
                    })
                })
                .collect(),
        }
    }

    fn unregister_all_items(&self) {
        if let Some(c) = &self.content {
            c.clear(self.gameplay.as_ref());
        }
    }
}

#[cfg(test)]
mod spill_policy_tests {
    use std::sync::Arc;

    use super::*;
    use crate::types::SpillPolicy;

    #[test]
    fn mock_mount_layer_accepts_spill_policy_never_in_memory() {
        let bridge = MockEngineBridge::new();
        let vp = VPath::new("data/world/derived.bxml").unwrap();
        let handle = bridge
            .mount_virtual_override(&vp, OverrideSource::in_memory_no_spill(&b"in-ram"[..]))
            .expect("mock mount layer must accept SpillPolicy::Never");
        let mounted = bridge.mounted_overrides();
        assert_eq!(mounted.len(), 1);
        assert_eq!(
            mounted[0].source,
            OverrideSource::InMemory {
                bytes: Arc::from(&b"in-ram"[..]),
                spill: SpillPolicy::Never,
            }
        );
        bridge.unmount_virtual_override(handle).unwrap();
    }
}
