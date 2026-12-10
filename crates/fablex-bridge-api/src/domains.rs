//! Six `0.x-experimental` object-safe RPG domain traits and payload/callback types.
//!
//! Every trait in this module is `Send + Sync`, 100% object-safe (`dyn`-compatible),
//! and explicitly tagged **`0.x-experimental`**.

use std::sync::Arc;

use fablex_abi::{FablexCharacterSlot, FablexDamageKind, FablexMenuEventKind};
use fablex_sdk::KeybindDescriptor;
use serde::{Deserialize, Serialize};

use crate::error::{BridgeError, BridgeResult};
use crate::types::{CallbackHandle, EntityHandle, HookControl, OverrideHandle, UiPanelHandle};
use crate::vpath::VPath;

// ============================================================================
// 1. Character Domain (0.x-experimental)
// ============================================================================

/// Standard character equipment and appearance slot (`0.x-experimental`).
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CharacterSlot {
    /// Head and helmet slot (`0`).
    Head = 0,
    /// Torso, jacket, or armor chest slot (`1`).
    Torso = 1,
    /// Hands and gauntlets slot (`2`).
    Hands = 2,
    /// Legs, trousers, and boots slot (`3`).
    Legs = 3,
    /// Hairstyle mesh slot (`4`).
    Hair = 4,
    /// Equipped weapon slot (`5`).
    Weapon = 5,
}

impl TryFrom<u32> for CharacterSlot {
    type Error = BridgeError;

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Head),
            1 => Ok(Self::Torso),
            2 => Ok(Self::Hands),
            3 => Ok(Self::Legs),
            4 => Ok(Self::Hair),
            5 => Ok(Self::Weapon),
            other => Err(BridgeError::InvalidArgument {
                param: "slot",
                reason: format!("unknown CharacterSlot discriminant {other}"),
            }),
        }
    }
}

impl From<FablexCharacterSlot> for CharacterSlot {
    fn from(value: FablexCharacterSlot) -> Self {
        match value {
            FablexCharacterSlot::Head => Self::Head,
            FablexCharacterSlot::Torso => Self::Torso,
            FablexCharacterSlot::Hands => Self::Hands,
            FablexCharacterSlot::Legs => Self::Legs,
            FablexCharacterSlot::Hair => Self::Hair,
            FablexCharacterSlot::Weapon => Self::Weapon,
        }
    }
}

impl From<CharacterSlot> for FablexCharacterSlot {
    fn from(value: CharacterSlot) -> Self {
        match value {
            CharacterSlot::Head => Self::Head,
            CharacterSlot::Torso => Self::Torso,
            CharacterSlot::Hands => Self::Hands,
            CharacterSlot::Legs => Self::Legs,
            CharacterSlot::Hair => Self::Hair,
            CharacterSlot::Weapon => Self::Weapon,
        }
    }
}

/// Custom wardrobe item descriptor registered with [`FableCharacterBridge`] (`0.x-experimental`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WardrobeItem {
    /// Namespaced `<mod_id>:<slug>` item identifier.
    pub namespaced_id: String,
    /// Appearance slot occupied by this wardrobe item.
    pub slot: CharacterSlot,
    /// Normalized virtual path to the `.modelbin` mesh asset.
    pub model_vpath: VPath,
    /// Optional normalized virtual path to an overriding `.materialbin` asset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material_vpath: Option<VPath>,
}

/// **`0.x-experimental`** Character bridge trait covering slot meshes, morphs, and wardrobe items.
pub trait FableCharacterBridge: Send + Sync {
    /// Overrides the mesh virtual path for `(entity, slot)`.
    fn set_slot_mesh_override(
        &self,
        entity: EntityHandle,
        slot: CharacterSlot,
        model_vpath: &VPath,
    ) -> BridgeResult<()>;

    /// Clears a previously set slot mesh override for `(entity, slot)`.
    fn clear_slot_mesh_override(
        &self,
        entity: EntityHandle,
        slot: CharacterSlot,
    ) -> BridgeResult<()>;

    /// Returns the active slot mesh override for `(entity, slot)`, if any.
    fn get_slot_mesh_override(
        &self,
        entity: EntityHandle,
        slot: CharacterSlot,
    ) -> BridgeResult<Option<VPath>>;

    /// Reads the current morph weight for `(entity, morph_id)` (defaults to `0.0` when unset).
    fn get_morph_weight(&self, entity: EntityHandle, morph_id: &str) -> BridgeResult<f32>;

    /// Sets the morph weight for `(entity, morph_id)`.
    fn set_morph_weight(
        &self,
        entity: EntityHandle,
        morph_id: &str,
        weight: f32,
    ) -> BridgeResult<()>;

    /// Registers a custom namespaced wardrobe item.
    fn register_wardrobe_item(&self, item: WardrobeItem) -> BridgeResult<()>;

    /// Lists all registered custom wardrobe items in deterministic order.
    fn list_wardrobe_items(&self) -> BridgeResult<Vec<WardrobeItem>>;
}

// ============================================================================
// 2. UI Domain (0.x-experimental)
// ============================================================================

/// Keyboard, mouse, and gamepad input gating state for the DX12 overlay (`0.x-experimental`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct InputCaptureState {
    /// When `true`, keyboard events are consumed by the overlay instead of the game.
    pub keyboard: bool,
    /// When `true`, mouse events are consumed by the overlay instead of the game.
    pub mouse: bool,
    /// When `true`, XInput/GameInput gamepad inputs are gated from the game.
    pub gamepad: bool,
}

/// Kind of native game menu transition (`0.x-experimental`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MenuEventKind {
    /// Native menu was opened.
    Opened,
    /// Native menu was closed.
    Closed,
}

impl From<FablexMenuEventKind> for MenuEventKind {
    fn from(value: FablexMenuEventKind) -> Self {
        match value {
            FablexMenuEventKind::Opened => Self::Opened,
            FablexMenuEventKind::Closed => Self::Closed,
        }
    }
}

impl From<MenuEventKind> for FablexMenuEventKind {
    fn from(value: MenuEventKind) -> Self {
        match value {
            MenuEventKind::Opened => Self::Opened,
            MenuEventKind::Closed => Self::Closed,
        }
    }
}

/// Native menu open/close lifecycle event (`0.x-experimental`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuEvent {
    /// Identifier of the native menu.
    pub menu_id: String,
    /// Lifecycle transition kind.
    pub kind: MenuEventKind,
}

/// Per-frame draw context passed to registered [`FableUiBridge`] panel callbacks (`0.x-experimental`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct UiDrawContext {
    /// Monotonic presented frame index.
    pub frame_index: u64,
    /// Swapchain viewport width in pixels.
    pub viewport_width: u32,
    /// Swapchain viewport height in pixels.
    pub viewport_height: u32,
    /// `true` when presenting HDR10 or scRGB output.
    pub hdr_active: bool,
    /// Recorded UI draw commands (populated by headless mock tests or diagnostic trace).
    pub commands: Vec<String>,
}

/// Thread-safe overlay panel draw callback (`0.x-experimental`).
pub type UiDrawCallback = Arc<dyn Fn(&mut UiDrawContext) + Send + Sync>;

/// Thread-safe native menu lifecycle event callback (`0.x-experimental`).
pub type MenuEventCallback = Arc<dyn Fn(&MenuEvent) + Send + Sync>;

/// **`0.x-experimental`** UI bridge trait covering DX12 overlay panels, input gating,
/// menu events, and declarative [`KeybindDescriptor`] registration.
pub trait FableUiBridge: Send + Sync {
    /// Returns `true` when the DX12 overlay is enabled (`false` in safe-mode `FX-E310`).
    fn is_overlay_enabled(&self) -> bool;

    /// Registers an overlay panel rendered on each frame.
    ///
    /// Returns [`BridgeError::OverlayDisabled`] (`FX-E310`) when the overlay is disabled.
    fn register_panel(
        &self,
        mod_id: &str,
        title: &str,
        draw_cb: UiDrawCallback,
    ) -> BridgeResult<UiPanelHandle>;

    /// Unregisters a previously registered overlay panel.
    fn unregister_panel(&self, handle: UiPanelHandle) -> BridgeResult<()>;

    /// Updates keyboard, mouse, and gamepad input capture gating state.
    fn set_input_capture(&self, capture: InputCaptureState) -> BridgeResult<()>;

    /// Returns the active input capture gating state.
    fn input_capture(&self) -> InputCaptureState;

    /// Subscribes to native menu open/close events.
    fn subscribe_menu_event(&self, cb: MenuEventCallback) -> BridgeResult<CallbackHandle>;

    /// Unsubscribes a previously registered menu lifecycle listener.
    fn unsubscribe_menu_event(&self, handle: CallbackHandle) -> BridgeResult<()>;

    /// Registers a declarative [`KeybindDescriptor`] for `mod_id`.
    fn register_keybind(&self, mod_id: &str, keybind: &KeybindDescriptor) -> BridgeResult<()>;
}

// ============================================================================
// 3. Economy Domain (0.x-experimental)
// ============================================================================

/// Single item entry in a shop's inventory (`0.x-experimental`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShopStockEntry {
    /// Canonical item identifier.
    pub item_id: String,
    /// Available stock quantity.
    pub quantity: u32,
    /// Base unit price in gold.
    pub base_price: i64,
}

/// Mutable shop population event (`0.x-experimental`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShopPopulateEvent {
    /// Shop identifier.
    pub shop_id: String,
    /// Vendor NPC identifier.
    pub vendor_id: String,
    /// Mutable stock list.
    pub entries: Vec<ShopStockEntry>,
}

/// Mutable item buy/sell price calculation event (`0.x-experimental`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceCalcEvent {
    /// Shop identifier.
    pub shop_id: String,
    /// Item identifier.
    pub item_id: String,
    /// `true` when the player is buying from the vendor, `false` when selling.
    pub is_buying: bool,
    /// Unmodified base price in gold.
    pub base_price: i64,
    /// Effective final price in gold (mutable by hooks).
    pub final_price: i64,
    /// Settlement reputation pricing modifier.
    pub reputation_modifier: f32,
}

/// Mutable property rent or wage payout event (`0.x-experimental`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropertyRentEvent {
    /// Property or stall identifier.
    pub property_id: String,
    /// Settlement identifier.
    pub settlement_id: String,
    /// Unmodified base payout in gold.
    pub base_amount: i64,
    /// Adjusted payout in gold (mutable by hooks).
    pub adjusted_amount: i64,
    /// `true` when representing a worker wage payout rather than tenant rent.
    pub is_wage: bool,
}

/// Mutable job / mini-game payout event (`0.x-experimental`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobRewardEvent {
    /// Job identifier (e.g., blacksmithing, woodcutting).
    pub job_id: String,
    /// Achieved quality tier.
    pub quality_tier: u32,
    /// Unmodified base gold reward.
    pub base_gold: i64,
    /// Effective final gold reward (mutable by hooks).
    pub final_gold: i64,
}

/// Priority-ordered shop population callback (`0.x-experimental`).
pub type ShopPopulateCallback = Arc<dyn Fn(&mut ShopPopulateEvent) -> HookControl + Send + Sync>;
/// Priority-ordered price calculation callback (`0.x-experimental`).
pub type PriceCalcCallback = Arc<dyn Fn(&mut PriceCalcEvent) -> HookControl + Send + Sync>;
/// Priority-ordered property rent/wage callback (`0.x-experimental`).
pub type PropertyRentCallback = Arc<dyn Fn(&mut PropertyRentEvent) -> HookControl + Send + Sync>;
/// Priority-ordered job reward callback (`0.x-experimental`).
pub type JobRewardCallback = Arc<dyn Fn(&mut JobRewardEvent) -> HookControl + Send + Sync>;

/// **`0.x-experimental`** Economy bridge trait covering shops, pricing, rent/wages, and jobs.
pub trait FableEconomyBridge: Send + Sync {
    /// Registers a priority-ordered shop population hook.
    fn register_shop_populate_hook(
        &self,
        priority: i32,
        cb: ShopPopulateCallback,
    ) -> BridgeResult<CallbackHandle>;

    /// Registers a priority-ordered price calculation hook.
    fn register_price_calc_hook(
        &self,
        priority: i32,
        cb: PriceCalcCallback,
    ) -> BridgeResult<CallbackHandle>;

    /// Registers a priority-ordered property rent/wage hook.
    fn register_property_rent_hook(
        &self,
        priority: i32,
        cb: PropertyRentCallback,
    ) -> BridgeResult<CallbackHandle>;

    /// Registers a priority-ordered job reward hook.
    fn register_job_reward_hook(
        &self,
        priority: i32,
        cb: JobRewardCallback,
    ) -> BridgeResult<CallbackHandle>;

    /// Unregisters any economy hook handle created by this domain.
    fn unregister_hook(&self, handle: CallbackHandle) -> BridgeResult<()>;
}

// ============================================================================
// 4. NPC Social Domain (0.x-experimental)
// ============================================================================

/// Mutable NPC daily routine transition event (`0.x-experimental`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NpcRoutineEvent {
    /// NPC identifier.
    pub npc_id: String,
    /// Routine state prior to the transition.
    pub previous_routine: String,
    /// Scheduled next routine state (mutable by hooks).
    pub next_routine: String,
    /// Optional employment role associated with this routine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub employment_role: Option<String>,
}

/// Mutable NPC affinity and relationship transition event (`0.x-experimental`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpcRelationshipEvent {
    /// NPC identifier.
    pub npc_id: String,
    /// Relationship category (e.g., `"friendship"`, `"romance"`, `"rivalry"`).
    pub relation_kind: String,
    /// Delta being applied to affinity (mutable by hooks).
    pub affinity_delta: f32,
    /// Resulting affinity score (mutable by hooks).
    pub current_affinity: f32,
}

/// Priority-ordered NPC routine transition callback (`0.x-experimental`).
pub type NpcRoutineCallback = Arc<dyn Fn(&mut NpcRoutineEvent) -> HookControl + Send + Sync>;
/// Priority-ordered NPC relationship change callback (`0.x-experimental`).
pub type NpcRelationshipCallback =
    Arc<dyn Fn(&mut NpcRelationshipEvent) -> HookControl + Send + Sync>;

/// **`0.x-experimental`** NPC Social bridge trait covering villager memory, reputation,
/// routines, and relationships.
pub trait FableNpcSocialBridge: Send + Sync {
    /// Reads an integer villager memory flag, returning `Ok(None)` when unset.
    fn get_memory_flag(&self, npc_id: &str, flag: &str) -> BridgeResult<Option<i64>>;

    /// Sets an integer villager memory flag.
    fn set_memory_flag(&self, npc_id: &str, flag: &str, value: i64) -> BridgeResult<()>;

    /// Reads a settlement's reputation score (defaults to `0.0` when unset).
    fn get_settlement_reputation(&self, settlement_id: &str) -> BridgeResult<f32>;

    /// Sets a settlement's reputation score.
    fn set_settlement_reputation(
        &self,
        settlement_id: &str,
        reputation: f32,
    ) -> BridgeResult<()>;

    /// Registers a priority-ordered hook on NPC daily routine transitions.
    fn register_routine_hook(
        &self,
        priority: i32,
        cb: NpcRoutineCallback,
    ) -> BridgeResult<CallbackHandle>;

    /// Registers a priority-ordered hook on NPC affinity/relationship changes.
    fn register_relationship_hook(
        &self,
        priority: i32,
        cb: NpcRelationshipCallback,
    ) -> BridgeResult<CallbackHandle>;

    /// Unregisters any NPC Social hook handle created by this domain.
    fn unregister_hook(&self, handle: CallbackHandle) -> BridgeResult<()>;
}

// ============================================================================
// 5. Combat Domain (0.x-experimental)
// ============================================================================

/// Combat damage classification (`0.x-experimental`).
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DamageKind {
    /// Close-quarters melee hit (`0`).
    Melee = 0,
    /// Ranged weapon hit (`1`).
    Ranged = 1,
    /// Will magic spell hit (`2`).
    WillSpell = 2,
    /// Environmental hazard hit (`3`).
    Environmental = 3,
    /// Other/custom damage source (`4`).
    Other = 4,
}

impl From<FablexDamageKind> for DamageKind {
    fn from(value: FablexDamageKind) -> Self {
        match value {
            FablexDamageKind::Melee => Self::Melee,
            FablexDamageKind::Ranged => Self::Ranged,
            FablexDamageKind::WillSpell => Self::WillSpell,
            FablexDamageKind::Environmental => Self::Environmental,
        }
    }
}

impl TryFrom<DamageKind> for FablexDamageKind {
    type Error = BridgeError;

    fn try_from(value: DamageKind) -> Result<Self, Self::Error> {
        match value {
            DamageKind::Melee => Ok(Self::Melee),
            DamageKind::Ranged => Ok(Self::Ranged),
            DamageKind::WillSpell => Ok(Self::WillSpell),
            DamageKind::Environmental => Ok(Self::Environmental),
            DamageKind::Other => Err(BridgeError::InvalidArgument {
                param: "damage_kind",
                reason: "DamageKind::Other has no direct FablexDamageKind V0 discriminant"
                    .to_owned(),
            }),
        }
    }
}

/// Mutable combat damage calculation event (`0.x-experimental`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombatDamageEvent {
    /// Attacking entity handle.
    pub attacker: EntityHandle,
    /// Defending entity handle.
    pub defender: EntityHandle,
    /// Damage category.
    pub damage_kind: DamageKind,
    /// Unmodified base damage amount.
    pub base_damage: f32,
    /// Effective final damage amount (mutable by hooks).
    pub final_damage: f32,
    /// Whether the hit is a critical strike.
    pub is_critical: bool,
}

/// Mutable Will spell upgrade event (`0.x-experimental`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpellUpgradeEvent {
    /// Casting entity handle.
    pub caster: EntityHandle,
    /// Spell identifier.
    pub spell_id: String,
    /// Previous spell tier level.
    pub previous_level: u32,
    /// New spell tier level (mutable by hooks).
    pub new_level: u32,
    /// Mana cost scaling multiplier (mutable by hooks).
    pub mana_cost_multiplier: f32,
}

/// Mutable combat finisher event (`0.x-experimental`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CombatFinisherEvent {
    /// Attacking entity handle.
    pub attacker: EntityHandle,
    /// Target entity handle.
    pub target: EntityHandle,
    /// Finisher identifier (mutable by hooks).
    pub finisher_id: String,
    /// Active combo counter.
    pub combo_count: u32,
}

/// Mutable combat encounter spawn wave event (`0.x-experimental`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EncounterSpawnEvent {
    /// Encounter identifier.
    pub encounter_id: String,
    /// Region identifier where the encounter is spawning.
    pub region_id: String,
    /// Mutable list of enemy archetypes scheduled to spawn.
    pub spawn_table: Vec<String>,
    /// Difficulty scaling multiplier (mutable by hooks).
    pub difficulty_scale: f32,
}

/// Priority-ordered combat damage hook callback (`0.x-experimental`).
pub type CombatDamageCallback = Arc<dyn Fn(&mut CombatDamageEvent) -> HookControl + Send + Sync>;
/// Priority-ordered Will spell upgrade hook callback (`0.x-experimental`).
pub type SpellUpgradeCallback = Arc<dyn Fn(&mut SpellUpgradeEvent) -> HookControl + Send + Sync>;
/// Priority-ordered combat finisher hook callback (`0.x-experimental`).
pub type CombatFinisherCallback =
    Arc<dyn Fn(&mut CombatFinisherEvent) -> HookControl + Send + Sync>;
/// Priority-ordered encounter spawn hook callback (`0.x-experimental`).
pub type EncounterSpawnCallback =
    Arc<dyn Fn(&mut EncounterSpawnEvent) -> HookControl + Send + Sync>;

/// **`0.x-experimental`** Combat bridge trait covering damage, Will spells, finishers,
/// weapon stats, and encounter spawning.
pub trait FableCombatBridge: Send + Sync {
    /// Registers a priority-ordered combat damage hook.
    fn register_damage_hook(
        &self,
        priority: i32,
        cb: CombatDamageCallback,
    ) -> BridgeResult<CallbackHandle>;

    /// Registers a priority-ordered Will spell upgrade hook.
    fn register_spell_upgrade_hook(
        &self,
        priority: i32,
        cb: SpellUpgradeCallback,
    ) -> BridgeResult<CallbackHandle>;

    /// Registers a priority-ordered combat finisher hook.
    fn register_finisher_hook(
        &self,
        priority: i32,
        cb: CombatFinisherCallback,
    ) -> BridgeResult<CallbackHandle>;

    /// Overrides a named floating-point stat on `weapon_id`.
    fn override_weapon_stat(
        &self,
        weapon_id: &str,
        stat_name: &str,
        value: f32,
    ) -> BridgeResult<()>;

    /// Reads an overridden weapon stat, if present.
    fn get_weapon_stat_override(
        &self,
        weapon_id: &str,
        stat_name: &str,
    ) -> BridgeResult<Option<f32>>;

    /// Registers a priority-ordered encounter spawn hook.
    fn register_encounter_spawn_hook(
        &self,
        priority: i32,
        cb: EncounterSpawnCallback,
    ) -> BridgeResult<CallbackHandle>;

    /// Unregisters any combat hook handle created by this domain.
    fn unregister_hook(&self, handle: CallbackHandle) -> BridgeResult<()>;
}

// ============================================================================
// 6. World Domain (0.x-experimental)
// ============================================================================

/// Quest stage transition notification payload (`0.x-experimental`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestStageEvent {
    /// Quest identifier.
    pub quest_id: String,
    /// Previous quest stage, or `None` if newly initialized.
    pub previous_stage: Option<i32>,
    /// Newly active quest stage.
    pub new_stage: i32,
}

/// Mutable Demon Door unlock evaluation event (`0.x-experimental`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DemonDoorEvent {
    /// Demon Door identifier.
    pub door_id: String,
    /// Player entity handle attempting the unlock.
    pub player: EntityHandle,
    /// Unlock state (mutable by hooks).
    pub unlocked: bool,
}

/// World region streaming event (`0.x-experimental`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionStreamEvent {
    /// Region identifier.
    pub region_id: String,
    /// `true` when loading into memory, `false` when unloading.
    pub loading: bool,
    /// `true` when triggered by fast travel.
    pub is_fast_travel: bool,
}

/// Priority-ordered quest stage transition hook callback (`0.x-experimental`).
pub type QuestStageCallback = Arc<dyn Fn(&QuestStageEvent) -> HookControl + Send + Sync>;
/// Priority-ordered Demon Door evaluation hook callback (`0.x-experimental`).
pub type DemonDoorCallback = Arc<dyn Fn(&mut DemonDoorEvent) -> HookControl + Send + Sync>;
/// Priority-ordered region streaming hook callback (`0.x-experimental`).
pub type RegionStreamCallback = Arc<dyn Fn(&RegionStreamEvent) -> HookControl + Send + Sync>;

/// **`0.x-experimental`** World bridge trait covering quests, Demon Doors, time/weather,
/// region streaming, and virtual audio overrides.
pub trait FableWorldBridge: Send + Sync {
    /// Reads the active numeric stage for `quest_id`, or `Ok(None)` if unset.
    fn get_quest_stage(&self, quest_id: &str) -> BridgeResult<Option<i32>>;

    /// Sets the active numeric stage for `quest_id` and notifies quest stage hooks.
    fn set_quest_stage(&self, quest_id: &str, stage: i32) -> BridgeResult<()>;

    /// Registers a priority-ordered hook on quest stage transitions.
    fn register_quest_stage_hook(
        &self,
        priority: i32,
        cb: QuestStageCallback,
    ) -> BridgeResult<CallbackHandle>;

    /// Registers a priority-ordered hook on Demon Door unlock evaluations.
    fn register_demon_door_hook(
        &self,
        priority: i32,
        cb: DemonDoorCallback,
    ) -> BridgeResult<CallbackHandle>;

    /// Sets the in-game time of day in hours (`0.0..=24.0`, must be finite).
    fn set_time_of_day(&self, hours_0_to_24: f32) -> BridgeResult<()>;

    /// Reads the currently overridden time of day in hours, if set.
    fn time_of_day(&self) -> BridgeResult<Option<f32>>;

    /// Sets or clears (`None`) the active weather override preset.
    fn set_weather_override(&self, weather_id: Option<&str>) -> BridgeResult<()>;

    /// Reads the active weather override preset, if any.
    fn weather_override(&self) -> BridgeResult<Option<String>>;

    /// Registers a priority-ordered hook on world region streaming events.
    fn register_region_stream_hook(
        &self,
        priority: i32,
        cb: RegionStreamCallback,
    ) -> BridgeResult<CallbackHandle>;

    /// Mounts a virtual audio override redirecting `cue_vpath` to `override_vpath`.
    fn mount_audio_override(
        &self,
        cue_vpath: &VPath,
        override_vpath: &VPath,
    ) -> BridgeResult<OverrideHandle>;

    /// Unmounts a previously mounted virtual audio override.
    fn unmount_audio_override(&self, handle: OverrideHandle) -> BridgeResult<()>;

    /// Unregisters any world hook handle created by this domain.
    fn unregister_hook(&self, handle: CallbackHandle) -> BridgeResult<()>;
}
