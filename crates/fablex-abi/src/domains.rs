//! Six `0.x-experimental` COM-style RPG domain vtables (`#[repr(C)]`).
//!
//! Every domain vtable begins with `struct_size: u32`, `version: u32`, and
//! `domain_ctx: *mut c_void`. Callers obtain pointers via
//! [`crate::FablexHostApi::query_domain`], which returns `NULL` when a domain is
//! unavailable or degraded on the active game build.

use core::ffi::c_void;

use crate::constants::FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1;
use crate::types::{
    FablexCallbackHandle, FablexEntityHandle, FablexStatus, FablexStr, FablexUiPanelHandle,
    FablexVec3,
};

// ============================================================================
// 1. Character Domain (0.x-experimental, Domain ID = 1)
// ============================================================================

/// Standard character equipment and appearance slot identifiers (`0.x-experimental`).
#[repr(u32)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum FablexCharacterSlot {
    /// Head and helmet slot.
    Head = 0,
    /// Torso, jacket, or armor chest slot.
    Torso = 1,
    /// Hands and gauntlets slot.
    Hands = 2,
    /// Legs, trousers, and boots slot.
    Legs = 3,
    /// Hairstyle mesh slot.
    Hair = 4,
    /// Equipped weapon slot.
    Weapon = 5,
}

impl FablexCharacterSlot {
    /// Returns the unsigned 32-bit integer discriminant for this slot.
    #[must_use]
    pub const fn as_u32(self) -> u32 {
        self as u32
    }

    /// Converts a raw `u32` slot identifier into a [`FablexCharacterSlot`], if recognized.
    #[must_use]
    pub const fn from_u32(val: u32) -> Option<Self> {
        match val {
            0 => Some(Self::Head),
            1 => Some(Self::Torso),
            2 => Some(Self::Hands),
            3 => Some(Self::Legs),
            4 => Some(Self::Hair),
            5 => Some(Self::Weapon),
            _ => None,
        }
    }
}

/// `0.x-experimental` Character domain vtable (`FABLEX_DOMAIN_CHARACTER`, version `0.1`).
///
/// Covers hero/NPC slot mesh overrides, morph weights, and custom wardrobe registration.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct FablexCharacterV0 {
    /// Size of this vtable in bytes.
    pub struct_size: u32,
    /// Packed domain version (`FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1`).
    pub version: u32,
    /// Opaque domain context passed to every method in this vtable.
    pub domain_ctx: *mut c_void,
    /// Overrides the mesh virtual path for an appearance slot (`slot` maps to `FablexCharacterSlot`).
    pub set_slot_mesh_override: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            slot: u32,
            vpath: FablexStr,
        ) -> FablexStatus,
    >,
    /// Reads the current morph weight for `morph_id` on `entity` into `*out_weight`.
    pub get_morph_weight: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            entity: FablexEntityHandle,
            morph_id: FablexStr,
            out_weight: *mut f32,
        ) -> FablexStatus,
    >,
    /// Sets the morph weight for `morph_id` on `entity`.
    pub set_morph_weight: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            entity: FablexEntityHandle,
            morph_id: FablexStr,
            weight: f32,
        ) -> FablexStatus,
    >,
    /// Registers a namespaced custom wardrobe item backed by model and material virtual paths.
    pub register_wardrobe_item: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            namespaced_id: FablexStr,
            model_vpath: FablexStr,
            material_vpath: FablexStr,
        ) -> FablexStatus,
    >,
}

impl FablexCharacterV0 {
    /// Creates an empty `FablexCharacterV0` with `struct_size` and `0.1` version populated.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            struct_size: core::mem::size_of::<Self>() as u32,
            version: FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1,
            domain_ctx: core::ptr::null_mut(),
            set_slot_mesh_override: None,
            get_morph_weight: None,
            set_morph_weight: None,
            register_wardrobe_item: None,
        }
    }
}

impl Default for FablexCharacterV0 {
    fn default() -> Self {
        Self::empty()
    }
}

// ============================================================================
// 2. UI Domain (0.x-experimental, Domain ID = 2)
// ============================================================================

/// Frame-scoped draw context supplied to registered DX12 overlay panel callbacks (`0.x-experimental`).
#[repr(C)]
#[derive(Debug, Default, Copy, Clone, PartialEq)]
pub struct FablexUiDrawContext {
    /// Handle of the panel currently being rendered.
    pub panel: FablexUiPanelHandle,
    /// Swapchain viewport width in pixels.
    pub viewport_width: u32,
    /// Swapchain viewport height in pixels.
    pub viewport_height: u32,
    /// Frame delta time in seconds.
    pub dt_seconds: f32,
    /// `true` when the active swapchain is presenting HDR10 or scRGB output.
    pub is_hdr: bool,
}

/// Callback invoked once per frame for a registered UI overlay panel (`0.x-experimental`).
pub type FablexUiDrawCallbackFn =
    Option<unsafe extern "C" fn(user_data: *mut c_void, draw_ctx: *const FablexUiDrawContext)>;

/// Kind of native game menu lifecycle transition (`0.x-experimental`).
#[repr(u32)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum FablexMenuEventKind {
    /// Native menu screen was opened.
    Opened = 0,
    /// Native menu screen was closed.
    Closed = 1,
}

impl FablexMenuEventKind {
    /// Returns the unsigned 32-bit integer discriminant for this event kind.
    #[must_use]
    pub const fn as_u32(self) -> u32 {
        self as u32
    }

    /// Converts a raw `u32` discriminant into a [`FablexMenuEventKind`], if recognized.
    #[must_use]
    pub const fn from_u32(val: u32) -> Option<Self> {
        match val {
            0 => Some(Self::Opened),
            1 => Some(Self::Closed),
            _ => None,
        }
    }
}

/// Native menu open/close notification payload (`0.x-experimental`).
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct FablexMenuEvent {
    /// Whether the menu was opened or closed.
    pub kind: FablexMenuEventKind,
    /// Non-owning UTF-8 identifier of the native menu.
    pub menu_id: FablexStr,
}

/// Callback invoked when a native game menu opens or closes (`0.x-experimental`).
pub type FablexMenuEventCallbackFn =
    Option<unsafe extern "C" fn(user_data: *mut c_void, event: *const FablexMenuEvent)>;

/// `0.x-experimental` UI domain vtable (`FABLEX_DOMAIN_UI`, version `0.1`).
///
/// Covers DX12 ImGui overlay panels, input gating, and menu lifecycle subscriptions.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct FablexUiV0 {
    /// Size of this vtable in bytes.
    pub struct_size: u32,
    /// Packed domain version (`FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1`).
    pub version: u32,
    /// Opaque domain context passed to every method in this vtable.
    pub domain_ctx: *mut c_void,
    /// Returns `true` when the DX12 overlay is enabled (false in safe-mode `FX-E310`).
    pub is_overlay_enabled: Option<unsafe extern "C" fn(domain_ctx: *mut c_void) -> bool>,
    /// Registers an overlay panel rendered by `draw_cb`.
    pub register_panel: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            mod_id: FablexStr,
            title: FablexStr,
            draw_cb: FablexUiDrawCallbackFn,
            user_data: *mut c_void,
            out_handle: *mut FablexUiPanelHandle,
        ) -> FablexStatus,
    >,
    /// Unregisters a previously registered overlay panel handle.
    pub unregister_panel: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            handle: FablexUiPanelHandle,
        ) -> FablexStatus,
    >,
    /// Updates keyboard, mouse, and gamepad input capture gating flags.
    pub set_input_capture: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            capture_keyboard: bool,
            capture_mouse: bool,
            capture_gamepad: bool,
        ) -> FablexStatus,
    >,
    /// Subscribes to native menu open/close lifecycle events.
    pub subscribe_menu_event: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            cb: FablexMenuEventCallbackFn,
            user_data: *mut c_void,
            out_handle: *mut FablexCallbackHandle,
        ) -> FablexStatus,
    >,
}

impl FablexUiV0 {
    /// Creates an empty `FablexUiV0` with `struct_size` and `0.1` version populated.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            struct_size: core::mem::size_of::<Self>() as u32,
            version: FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1,
            domain_ctx: core::ptr::null_mut(),
            is_overlay_enabled: None,
            register_panel: None,
            unregister_panel: None,
            set_input_capture: None,
            subscribe_menu_event: None,
        }
    }
}

impl Default for FablexUiV0 {
    fn default() -> Self {
        Self::empty()
    }
}

// ============================================================================
// 3. Economy Domain (0.x-experimental, Domain ID = 3)
// ============================================================================

/// Mutable shop inventory population event payload (`0.x-experimental`).
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct FablexShopPopulateEvent {
    /// Identifier of the shop being populated.
    pub shop_id: FablexStr,
    /// Entity handle of the vendor NPC.
    pub vendor: FablexEntityHandle,
    /// Number of stock entries currently scheduled for the shop.
    pub stock_count: u32,
}

/// Callback invoked when a shop's inventory is populated (`0.x-experimental`).
pub type FablexShopPopulateCallbackFn =
    Option<unsafe extern "C" fn(user_data: *mut c_void, event: *mut FablexShopPopulateEvent)>;

/// Mutable item buy/sell price calculation event payload (`0.x-experimental`).
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct FablexPriceCalcEvent {
    /// Identifier of the shop calculating the price.
    pub shop_id: FablexStr,
    /// Identifier of the item being priced.
    pub item_id: FablexStr,
    /// Unmodified base price in gold.
    pub base_price: i64,
    /// Effective final price in gold (mutable by hooks).
    pub final_price: i64,
    /// Active reputation pricing multiplier.
    pub reputation_factor: f32,
}

/// Callback invoked during item price calculation (`0.x-experimental`).
pub type FablexPriceCalcCallbackFn =
    Option<unsafe extern "C" fn(user_data: *mut c_void, event: *mut FablexPriceCalcEvent)>;

/// Mutable property rent or wage payout event payload (`0.x-experimental`).
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct FablexPropertyRentEvent {
    /// Identifier of the owned property or stall.
    pub property_id: FablexStr,
    /// Unmodified base rent payout in gold.
    pub base_rent: i64,
    /// Effective final rent payout in gold (mutable by hooks).
    pub final_rent: i64,
    /// Applied settlement tax rate in `[0.0, 1.0]`.
    pub tax_rate: f32,
}

/// Callback invoked when computing property rent or wage payouts (`0.x-experimental`).
pub type FablexPropertyRentCallbackFn =
    Option<unsafe extern "C" fn(user_data: *mut c_void, event: *mut FablexPropertyRentEvent)>;

/// Mutable mini-game or job payout event payload (`0.x-experimental`).
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct FablexJobRewardEvent {
    /// Identifier of the completed job (e.g., blacksmithing, woodcutting).
    pub job_id: FablexStr,
    /// Performance quality tier achieved.
    pub tier: u32,
    /// Unmodified base reward in gold.
    pub base_reward: i64,
    /// Effective final reward in gold (mutable by hooks).
    pub final_reward: i64,
}

/// Callback invoked when computing a job reward payout (`0.x-experimental`).
pub type FablexJobRewardCallbackFn =
    Option<unsafe extern "C" fn(user_data: *mut c_void, event: *mut FablexJobRewardEvent)>;

/// `0.x-experimental` Economy domain vtable (`FABLEX_DOMAIN_ECONOMY`, version `0.1`).
///
/// Covers shop population, price calculation, property rent, and job reward hooks.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct FablexEconomyV0 {
    /// Size of this vtable in bytes.
    pub struct_size: u32,
    /// Packed domain version (`FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1`).
    pub version: u32,
    /// Opaque domain context passed to every method in this vtable.
    pub domain_ctx: *mut c_void,
    /// Registers a priority-ordered hook on shop stock population.
    pub register_shop_populate_hook: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            priority: i32,
            cb: FablexShopPopulateCallbackFn,
            user_data: *mut c_void,
            out_handle: *mut FablexCallbackHandle,
        ) -> FablexStatus,
    >,
    /// Registers a priority-ordered hook on item price calculation.
    pub register_price_calc_hook: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            priority: i32,
            cb: FablexPriceCalcCallbackFn,
            user_data: *mut c_void,
            out_handle: *mut FablexCallbackHandle,
        ) -> FablexStatus,
    >,
    /// Registers a priority-ordered hook on property rent and wage payouts.
    pub register_property_rent_hook: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            priority: i32,
            cb: FablexPropertyRentCallbackFn,
            user_data: *mut c_void,
            out_handle: *mut FablexCallbackHandle,
        ) -> FablexStatus,
    >,
    /// Registers a priority-ordered hook on job reward payouts.
    pub register_job_reward_hook: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            priority: i32,
            cb: FablexJobRewardCallbackFn,
            user_data: *mut c_void,
            out_handle: *mut FablexCallbackHandle,
        ) -> FablexStatus,
    >,
}

impl FablexEconomyV0 {
    /// Creates an empty `FablexEconomyV0` with `struct_size` and `0.1` version populated.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            struct_size: core::mem::size_of::<Self>() as u32,
            version: FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1,
            domain_ctx: core::ptr::null_mut(),
            register_shop_populate_hook: None,
            register_price_calc_hook: None,
            register_property_rent_hook: None,
            register_job_reward_hook: None,
        }
    }
}

impl Default for FablexEconomyV0 {
    fn default() -> Self {
        Self::empty()
    }
}

// ============================================================================
// 4. NPC Social Domain (0.x-experimental, Domain ID = 4)
// ============================================================================

/// Mutable NPC daily routine transition event payload (`0.x-experimental`).
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct FablexNpcRoutineEvent {
    /// Identifier of the NPC whose routine is transitioning.
    pub npc_id: FablexStr,
    /// Identifier of the target routine state.
    pub routine_id: FablexStr,
    /// Current in-game hour of day in `[0.0, 24.0]`.
    pub hour_of_day: f32,
    /// Set to `true` by a hook to block the scheduled routine transition.
    pub override_blocked: bool,
}

/// Callback invoked on NPC daily routine transitions (`0.x-experimental`).
pub type FablexNpcRoutineCallbackFn =
    Option<unsafe extern "C" fn(user_data: *mut c_void, event: *mut FablexNpcRoutineEvent)>;

/// Mutable NPC affinity and relationship change event payload (`0.x-experimental`).
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct FablexNpcRelationshipEvent {
    /// Identifier of the NPC whose relationship state changed.
    pub npc_id: FablexStr,
    /// Affinity score prior to the transition.
    pub affinity_before: f32,
    /// Affinity score after the transition (mutable by hooks).
    pub affinity_after: f32,
    /// Resulting relationship tier index (mutable by hooks).
    pub relationship_tier: i32,
}

/// Callback invoked when an NPC's affinity or relationship tier changes (`0.x-experimental`).
pub type FablexNpcRelationshipCallbackFn =
    Option<unsafe extern "C" fn(user_data: *mut c_void, event: *mut FablexNpcRelationshipEvent)>;

/// `0.x-experimental` NPC Social domain vtable (`FABLEX_DOMAIN_NPC_SOCIAL`, version `0.1`).
///
/// Covers villager memory flags, settlement reputation, routines, and relationships.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct FablexNpcSocialV0 {
    /// Size of this vtable in bytes.
    pub struct_size: u32,
    /// Packed domain version (`FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1`).
    pub version: u32,
    /// Opaque domain context passed to every method in this vtable.
    pub domain_ctx: *mut c_void,
    /// Reads an integer villager memory flag into `*out_value`.
    pub get_memory_flag: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            npc_id: FablexStr,
            flag: FablexStr,
            out_value: *mut i64,
        ) -> FablexStatus,
    >,
    /// Writes an integer villager memory flag.
    pub set_memory_flag: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            npc_id: FablexStr,
            flag: FablexStr,
            value: i64,
        ) -> FablexStatus,
    >,
    /// Reads a settlement's reputation score into `*out_reputation`.
    pub get_settlement_reputation: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            settlement_id: FablexStr,
            out_reputation: *mut f32,
        ) -> FablexStatus,
    >,
    /// Sets a settlement's reputation score.
    pub set_settlement_reputation: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            settlement_id: FablexStr,
            reputation: f32,
        ) -> FablexStatus,
    >,
    /// Registers a priority-ordered hook on NPC routine transitions.
    pub register_routine_hook: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            priority: i32,
            cb: FablexNpcRoutineCallbackFn,
            user_data: *mut c_void,
            out_handle: *mut FablexCallbackHandle,
        ) -> FablexStatus,
    >,
    /// Registers a priority-ordered hook on NPC relationship changes.
    pub register_relationship_hook: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            priority: i32,
            cb: FablexNpcRelationshipCallbackFn,
            user_data: *mut c_void,
            out_handle: *mut FablexCallbackHandle,
        ) -> FablexStatus,
    >,
}

impl FablexNpcSocialV0 {
    /// Creates an empty `FablexNpcSocialV0` with `struct_size` and `0.1` version populated.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            struct_size: core::mem::size_of::<Self>() as u32,
            version: FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1,
            domain_ctx: core::ptr::null_mut(),
            get_memory_flag: None,
            set_memory_flag: None,
            get_settlement_reputation: None,
            set_settlement_reputation: None,
            register_routine_hook: None,
            register_relationship_hook: None,
        }
    }
}

impl Default for FablexNpcSocialV0 {
    fn default() -> Self {
        Self::empty()
    }
}

// ============================================================================
// 5. Combat Domain (0.x-experimental, Domain ID = 5)
// ============================================================================

/// Broad classification of a combat damage hit (`0.x-experimental`).
#[repr(u32)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum FablexDamageKind {
    /// Close-quarters melee weapon hit.
    Melee = 0,
    /// Bow, firearm, or thrown ranged hit.
    Ranged = 1,
    /// Will magic spell hit.
    WillSpell = 2,
    /// Trap, fall, or environmental hazard damage.
    Environmental = 3,
}

impl FablexDamageKind {
    /// Returns the unsigned 32-bit integer discriminant for this damage kind.
    #[must_use]
    pub const fn as_u32(self) -> u32 {
        self as u32
    }

    /// Converts a raw `u32` discriminant into a [`FablexDamageKind`], if recognized.
    #[must_use]
    pub const fn from_u32(val: u32) -> Option<Self> {
        match val {
            0 => Some(Self::Melee),
            1 => Some(Self::Ranged),
            2 => Some(Self::WillSpell),
            3 => Some(Self::Environmental),
            _ => None,
        }
    }
}

/// Mutable combat damage calculation event payload (`0.x-experimental`).
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct FablexDamageEvent {
    /// Attacking entity handle.
    pub attacker: FablexEntityHandle,
    /// Defending target entity handle.
    pub target: FablexEntityHandle,
    /// Damage category.
    pub kind: FablexDamageKind,
    /// Unmodified base damage amount.
    pub base_damage: f32,
    /// Effective damage amount (mutable by hooks).
    pub final_damage: f32,
    /// Set to `true` by a hook to cancel the damage application entirely.
    pub cancelled: bool,
}

/// Callback invoked during combat damage calculation (`0.x-experimental`).
pub type FablexDamageCallbackFn =
    Option<unsafe extern "C" fn(user_data: *mut c_void, event: *mut FablexDamageEvent)>;

/// Mutable Will spell upgrade event payload (`0.x-experimental`).
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct FablexSpellUpgradeEvent {
    /// Entity casting or upgrading the Will spell.
    pub caster: FablexEntityHandle,
    /// Identifier of the spell.
    pub spell_id: FablexStr,
    /// Upgraded spell tier level.
    pub level: u32,
    /// Mana cost for this tier (mutable by hooks).
    pub mana_cost: f32,
    /// Damage/effect power multiplier (mutable by hooks).
    pub power_scale: f32,
}

/// Callback invoked when a Will spell upgrade is applied or evaluated (`0.x-experimental`).
pub type FablexSpellUpgradeCallbackFn =
    Option<unsafe extern "C" fn(user_data: *mut c_void, event: *mut FablexSpellUpgradeEvent)>;

/// Mutable combat finisher trigger event payload (`0.x-experimental`).
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct FablexFinisherEvent {
    /// Attacking entity handle.
    pub attacker: FablexEntityHandle,
    /// Target entity handle.
    pub target: FablexEntityHandle,
    /// Identifier of the candidate finisher animation or move.
    pub finisher_id: FablexStr,
    /// Whether the finisher is allowed to trigger (mutable by hooks).
    pub allow_trigger: bool,
}

/// Callback invoked when evaluating a combat finisher trigger (`0.x-experimental`).
pub type FablexFinisherCallbackFn =
    Option<unsafe extern "C" fn(user_data: *mut c_void, event: *mut FablexFinisherEvent)>;

/// Mutable encounter spawn event payload (`0.x-experimental`).
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct FablexEncounterSpawnEvent {
    /// Identifier of the encounter table being spawned.
    pub encounter_id: FablexStr,
    /// World-space spawn anchor position.
    pub spawn_pos: FablexVec3,
    /// Number of actors scheduled to spawn (mutable by hooks).
    pub count: u32,
    /// Encounter difficulty multiplier (mutable by hooks).
    pub difficulty_scale: f32,
}

/// Callback invoked when spawning a combat encounter (`0.x-experimental`).
pub type FablexEncounterSpawnCallbackFn =
    Option<unsafe extern "C" fn(user_data: *mut c_void, event: *mut FablexEncounterSpawnEvent)>;

/// `0.x-experimental` Combat domain vtable (`FABLEX_DOMAIN_COMBAT`, version `0.1`).
///
/// Covers damage, Will spell upgrades, finishers, weapon stat overrides, and encounter spawns.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct FablexCombatV0 {
    /// Size of this vtable in bytes.
    pub struct_size: u32,
    /// Packed domain version (`FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1`).
    pub version: u32,
    /// Opaque domain context passed to every method in this vtable.
    pub domain_ctx: *mut c_void,
    /// Registers a priority-ordered hook on combat damage calculation.
    pub register_damage_hook: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            priority: i32,
            cb: FablexDamageCallbackFn,
            user_data: *mut c_void,
            out_handle: *mut FablexCallbackHandle,
        ) -> FablexStatus,
    >,
    /// Registers a priority-ordered hook on Will spell upgrades.
    pub register_spell_upgrade_hook: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            priority: i32,
            cb: FablexSpellUpgradeCallbackFn,
            user_data: *mut c_void,
            out_handle: *mut FablexCallbackHandle,
        ) -> FablexStatus,
    >,
    /// Registers a priority-ordered hook on combat finishers.
    pub register_finisher_hook: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            priority: i32,
            cb: FablexFinisherCallbackFn,
            user_data: *mut c_void,
            out_handle: *mut FablexCallbackHandle,
        ) -> FablexStatus,
    >,
    /// Overrides a named floating-point stat on a weapon identifier.
    pub override_weapon_stat: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            weapon_id: FablexStr,
            stat_name: FablexStr,
            value: f32,
        ) -> FablexStatus,
    >,
    /// Registers a priority-ordered hook on encounter spawn waves.
    pub register_encounter_spawn_hook: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            priority: i32,
            cb: FablexEncounterSpawnCallbackFn,
            user_data: *mut c_void,
            out_handle: *mut FablexCallbackHandle,
        ) -> FablexStatus,
    >,
}

impl FablexCombatV0 {
    /// Creates an empty `FablexCombatV0` with `struct_size` and `0.1` version populated.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            struct_size: core::mem::size_of::<Self>() as u32,
            version: FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1,
            domain_ctx: core::ptr::null_mut(),
            register_damage_hook: None,
            register_spell_upgrade_hook: None,
            register_finisher_hook: None,
            override_weapon_stat: None,
            register_encounter_spawn_hook: None,
        }
    }
}

impl Default for FablexCombatV0 {
    fn default() -> Self {
        Self::empty()
    }
}

// ============================================================================
// 6. World Domain (0.x-experimental, Domain ID = 6)
// ============================================================================

/// Read-only quest stage change notification payload (`0.x-experimental`).
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct FablexQuestStageEvent {
    /// Identifier of the quest that transitioned stages.
    pub quest_id: FablexStr,
    /// Previous quest stage number.
    pub previous_stage: i32,
    /// Newly active quest stage number.
    pub new_stage: i32,
}

/// Callback invoked when a quest changes stage (`0.x-experimental`).
pub type FablexQuestStageCallbackFn =
    Option<unsafe extern "C" fn(user_data: *mut c_void, event: *const FablexQuestStageEvent)>;

/// Mutable Demon Door unlock evaluation event payload (`0.x-experimental`).
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct FablexDemonDoorEvent {
    /// Identifier of the Demon Door.
    pub door_id: FablexStr,
    /// Whether the door is currently unlocked.
    pub unlocked: bool,
    /// Whether the pending unlock attempt is permitted (mutable by hooks).
    pub allow_unlock: bool,
}

/// Callback invoked when a Demon Door unlock is evaluated (`0.x-experimental`).
pub type FablexDemonDoorCallbackFn =
    Option<unsafe extern "C" fn(user_data: *mut c_void, event: *mut FablexDemonDoorEvent)>;

/// Read-only world region streaming notification payload (`0.x-experimental`).
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct FablexRegionStreamEvent {
    /// Identifier of the region cell being loaded or unloaded.
    pub region_id: FablexStr,
    /// `true` when loading into memory, `false` when unloading.
    pub loading: bool,
    /// Current player world-space position.
    pub player_pos: FablexVec3,
}

/// Callback invoked when a world region streams in or out (`0.x-experimental`).
pub type FablexRegionStreamCallbackFn =
    Option<unsafe extern "C" fn(user_data: *mut c_void, event: *const FablexRegionStreamEvent)>;

/// `0.x-experimental` World domain vtable (`FABLEX_DOMAIN_WORLD`, version `0.1`).
///
/// Covers quest stages, Demon Doors, time of day, weather, region streaming, and audio overrides.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct FablexWorldV0 {
    /// Size of this vtable in bytes.
    pub struct_size: u32,
    /// Packed domain version (`FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1`).
    pub version: u32,
    /// Opaque domain context passed to every method in this vtable.
    pub domain_ctx: *mut c_void,
    /// Reads the current numeric stage of `quest_id` into `*out_stage`.
    pub get_quest_stage: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            quest_id: FablexStr,
            out_stage: *mut i32,
        ) -> FablexStatus,
    >,
    /// Sets the numeric stage of `quest_id`.
    pub set_quest_stage: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            quest_id: FablexStr,
            stage: i32,
        ) -> FablexStatus,
    >,
    /// Registers a priority-ordered hook on quest stage transitions.
    pub register_quest_stage_hook: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            priority: i32,
            cb: FablexQuestStageCallbackFn,
            user_data: *mut c_void,
            out_handle: *mut FablexCallbackHandle,
        ) -> FablexStatus,
    >,
    /// Registers a priority-ordered hook on Demon Door unlock evaluations.
    pub register_demon_door_hook: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            priority: i32,
            cb: FablexDemonDoorCallbackFn,
            user_data: *mut c_void,
            out_handle: *mut FablexCallbackHandle,
        ) -> FablexStatus,
    >,
    /// Sets the in-game time of day in hours (`0.0..=24.0`).
    pub set_time_of_day: Option<
        unsafe extern "C" fn(domain_ctx: *mut c_void, hours_0_to_24: f32) -> FablexStatus,
    >,
    /// Overrides the active weather preset (empty string clears the override).
    pub set_weather_override: Option<
        unsafe extern "C" fn(domain_ctx: *mut c_void, weather_id: FablexStr) -> FablexStatus,
    >,
    /// Registers a priority-ordered hook on world region streaming events.
    pub register_region_stream_hook: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            priority: i32,
            cb: FablexRegionStreamCallbackFn,
            user_data: *mut c_void,
            out_handle: *mut FablexCallbackHandle,
        ) -> FablexStatus,
    >,
    /// Mounts a virtual audio override redirecting `cue_vpath` to `override_vpath`.
    pub mount_audio_override: Option<
        unsafe extern "C" fn(
            domain_ctx: *mut c_void,
            cue_vpath: FablexStr,
            override_vpath: FablexStr,
        ) -> FablexStatus,
    >,
}

impl FablexWorldV0 {
    /// Creates an empty `FablexWorldV0` with `struct_size` and `0.1` version populated.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            struct_size: core::mem::size_of::<Self>() as u32,
            version: FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1,
            domain_ctx: core::ptr::null_mut(),
            get_quest_stage: None,
            set_quest_stage: None,
            register_quest_stage_hook: None,
            register_demon_door_hook: None,
            set_time_of_day: None,
            set_weather_override: None,
            register_region_stream_hook: None,
            mount_audio_override: None,
        }
    }
}

impl Default for FablexWorldV0 {
    fn default() -> Self {
        Self::empty()
    }
}
