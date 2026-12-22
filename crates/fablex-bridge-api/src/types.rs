//! Core value types, opaque handles, `DomainId`, and hook dispatch context types.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

use fablex_abi::{
    FablexCallbackHandle, FablexDomainId, FablexEntityHandle, FablexOverrideHandle,
    FablexUiPanelHandle, FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1,
};
use serde::{Deserialize, Serialize};

use crate::error::BridgeError;
use crate::vpath::VPath;

/// Metadata identifying the running Fable game executable and Steam depot build.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GameBuildInfo {
    /// Steam AppID for the target Fable release (`0` for synthetic/mock builds).
    pub steam_app_id: u32,
    /// Steam depot BuildID identifying the exact game patch level.
    pub steam_build_id: u64,
    /// Game executable version string (e.g., `"1.0.0"` or `"1.0.0.0"`).
    pub exe_version: String,
    /// Optional lowercase hex SHA-256 hash of the game executable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exe_sha256: Option<String>,
}

impl Default for GameBuildInfo {
    fn default() -> Self {
        Self {
            steam_app_id: 0,
            steam_build_id: 1,
            exe_version: "0.1.0-mock".to_owned(),
            exe_sha256: None,
        }
    }
}

/// Whether an [`OverrideSource::InMemory`] payload may be materialized to disk when the
/// active VFS layer only supports loose-file path redirection (`F-71`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpillPolicy {
    /// Mod-authored bytes that may be spilled to `_runtime/cache/` by the loose-file VFS layer.
    #[default]
    Allowed,
    /// Bytes that must stay strictly in memory (D11), above all anything decrypted: refused by
    /// the loose-file layer and served only by an in-memory engine mount layer. The game's plain
    /// data files with patches applied are not in this group: the runtime keeps those on disk
    /// while they are in use, because the game can only open a file.
    Never,
}

/// Backing data source for a mounted virtual asset override.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverrideSource {
    /// Redirects the virtual asset to a file on disk (e.g., loose `assets/` or `_runtime/cache/`).
    FilePath(PathBuf),
    /// Serves pre-materialized bytes directly from memory (compatible with DirectStorage memory source).
    InMemory {
        /// Raw override payload bytes.
        bytes: Arc<[u8]>,
        /// Whether the loose-file VFS layer may spill these bytes to disk (`F-71`).
        spill: SpillPolicy,
    },
}

impl OverrideSource {
    /// Constructs a file-backed [`OverrideSource::FilePath`].
    #[must_use]
    pub fn file_path(path: impl Into<PathBuf>) -> Self {
        Self::FilePath(path.into())
    }

    /// Constructs a memory-backed [`OverrideSource::InMemory`] with [`SpillPolicy::Allowed`].
    #[must_use]
    pub fn in_memory(bytes: impl Into<Arc<[u8]>>) -> Self {
        Self::InMemory {
            bytes: bytes.into(),
            spill: SpillPolicy::Allowed,
        }
    }

    /// Constructs a memory-backed [`OverrideSource::InMemory`] with [`SpillPolicy::Never`].
    ///
    /// Used for decrypted data (decision D11): the loose-file VFS layer refuses to spill these
    /// bytes to disk.
    #[must_use]
    pub fn in_memory_no_spill(bytes: impl Into<Arc<[u8]>>) -> Self {
        Self::InMemory {
            bytes: bytes.into(),
            spill: SpillPolicy::Never,
        }
    }

    /// Constructs a memory-backed [`OverrideSource::InMemory`] with an explicit [`SpillPolicy`].
    #[must_use]
    pub fn in_memory_with_policy(bytes: impl Into<Arc<[u8]>>, spill: SpillPolicy) -> Self {
        Self::InMemory {
            bytes: bytes.into(),
            spill,
        }
    }
}

/// Opaque handle representing a mounted virtual asset or audio override.
///
/// The sentinel value `0` ([`OverrideHandle::INVALID`]) represents an invalid handle.
#[repr(transparent)]
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
pub struct OverrideHandle(pub u64);

impl OverrideHandle {
    /// Sentinel value representing an invalid or unset override handle (`0`).
    pub const INVALID: Self = Self(0);

    /// Returns `true` when this handle is non-zero.
    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.0 != 0
    }

    /// Returns the underlying raw `u64` identifier.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

impl From<FablexOverrideHandle> for OverrideHandle {
    fn from(value: FablexOverrideHandle) -> Self {
        Self(value.0)
    }
}

impl From<OverrideHandle> for FablexOverrideHandle {
    fn from(value: OverrideHandle) -> Self {
        Self(value.0)
    }
}

/// Opaque handle representing a registered hook callback or event listener.
///
/// The sentinel value `0` ([`CallbackHandle::INVALID`]) represents an invalid handle.
#[repr(transparent)]
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
pub struct CallbackHandle(pub u64);

impl CallbackHandle {
    /// Sentinel value representing an invalid or unset callback handle (`0`).
    pub const INVALID: Self = Self(0);

    /// Returns `true` when this handle is non-zero.
    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.0 != 0
    }

    /// Returns the underlying raw `u64` identifier.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

impl From<FablexCallbackHandle> for CallbackHandle {
    fn from(value: FablexCallbackHandle) -> Self {
        Self(value.0)
    }
}

impl From<CallbackHandle> for FablexCallbackHandle {
    fn from(value: CallbackHandle) -> Self {
        Self(value.0)
    }
}

/// Opaque handle representing a runtime game entity (player hero, NPC, enemy).
///
/// The sentinel value `0` ([`EntityHandle::INVALID`]) represents an invalid or unspecified
/// entity handle (matching [`FablexEntityHandle::INVALID`]), while `1`
/// ([`EntityHandle::PLAYER`]) identifies the local player hero.
#[repr(transparent)]
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
pub struct EntityHandle(pub u64);

impl EntityHandle {
    /// Sentinel value representing an invalid or unspecified entity handle (`0`).
    pub const INVALID: Self = Self(0);

    /// Canonical valid handle representing the local player hero (`1`).
    pub const PLAYER: Self = Self(1);

    /// Returns `true` when this handle is non-zero.
    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.0 != 0
    }

    /// Returns the underlying raw `u64` identifier.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

impl From<FablexEntityHandle> for EntityHandle {
    fn from(value: FablexEntityHandle) -> Self {
        Self(value.0)
    }
}

impl From<EntityHandle> for FablexEntityHandle {
    fn from(value: EntityHandle) -> Self {
        Self(value.0)
    }
}

/// Save-persistent identity of an actor, opaque to mods.
///
/// An [`EntityHandle`] is only valid for one session; a `PersistentActorId` names the same
/// actor across save and load, so per-actor co-save data can be keyed by it. Mods must treat
/// the value as opaque: it is stored and compared, never decoded.
///
/// The top bit ([`PersistentActorId::CORE_ISSUED_BIT`]) is reserved for IDs the core issues
/// itself to actors the game gives no stable ID. The game's own IDs never set it. `0` is
/// [`PersistentActorId::INVALID`].
///
/// Serializes as a JSON number when it fits in `2^53` and as a decimal string otherwise, so it
/// survives the JSON boundary between mods without losing precision; both forms deserialize.
#[repr(transparent)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PersistentActorId(pub u64);

impl PersistentActorId {
    /// Sentinel for "no actor" (`0`).
    pub const INVALID: Self = Self(0);

    /// Bit set on IDs issued by the core rather than taken from the game.
    pub const CORE_ISSUED_BIT: u64 = 1 << 63;

    /// Largest integer a JSON number carries exactly in every mod language (`2^53`).
    const JSON_SAFE_MAX: u64 = 1 << 53;

    /// Returns `true` when this ID is non-zero.
    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.0 != 0
    }

    /// Returns `true` when the core issued this ID (top bit set).
    #[must_use]
    pub const fn is_core_issued(self) -> bool {
        self.0 & Self::CORE_ISSUED_BIT != 0
    }

    /// Builds a core-issued ID from a sequence number. Returns `None` for `0` or a number
    /// that already uses the reserved top bit.
    #[must_use]
    pub const fn core_issued(seq: u64) -> Option<Self> {
        if seq == 0 || seq & Self::CORE_ISSUED_BIT != 0 {
            None
        } else {
            Some(Self(seq | Self::CORE_ISSUED_BIT))
        }
    }

    /// Returns the underlying raw `u64`.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

impl fmt::Display for PersistentActorId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl FromStr for PersistentActorId {
    type Err = std::num::ParseIntError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.trim().parse::<u64>().map(Self)
    }
}

impl Serialize for PersistentActorId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.0 <= Self::JSON_SAFE_MAX {
            serializer.serialize_u64(self.0)
        } else {
            serializer.collect_str(&self.0)
        }
    }
}

impl<'de> Deserialize<'de> for PersistentActorId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Num(u64),
            Text(String),
        }
        match Repr::deserialize(deserializer)? {
            Repr::Num(n) => Ok(Self(n)),
            Repr::Text(s) => s.parse().map_err(serde::de::Error::custom),
        }
    }
}

/// Opaque handle representing a registered DX12 overlay UI panel.
///
/// The sentinel value `0` ([`UiPanelHandle::INVALID`]) represents an invalid handle.
#[repr(transparent)]
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
pub struct UiPanelHandle(pub u64);

impl UiPanelHandle {
    /// Sentinel value representing an invalid or unset UI panel handle (`0`).
    pub const INVALID: Self = Self(0);

    /// Returns `true` when this handle is non-zero.
    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.0 != 0
    }

    /// Returns the underlying raw `u64` identifier.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

impl From<FablexUiPanelHandle> for UiPanelHandle {
    fn from(value: FablexUiPanelHandle) -> Self {
        Self(value.0)
    }
}

impl From<UiPanelHandle> for FablexUiPanelHandle {
    fn from(value: UiPanelHandle) -> Self {
        Self(value.0)
    }
}

/// Serde-enabled identifier for the six `0.x-experimental` [`crate::FableRpgBridge`] domains.
///
/// Serializes as exact lowercase `snake_case` strings matching `schemas/manifest.schema.json`
/// (`required_domains`) and converts losslessly to/from [`FablexDomainId`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainId {
    /// Character meshes, morph weights, and wardrobe items (`"character"`, ABI ID `1`).
    Character,
    /// DX12 overlay, native HUD overrides, menu events, and input capture (`"ui"`, ABI ID `2`).
    Ui,
    /// Shops, pricing, property rent/wages, and job rewards (`"economy"`, ABI ID `3`).
    Economy,
    /// Villager memory, routines, settlement reputation, and relationships (`"npc_social"`, ABI ID `4`).
    NpcSocial,
    /// Damage, Will spell upgrades, finishers, weapon stats, and encounters (`"combat"`, ABI ID `5`).
    Combat,
    /// Quests, Demon Doors, region streaming, time/weather, and audio overrides (`"world"`, ABI ID `6`).
    World,
}

impl DomainId {
    /// All six FableExt RPG domains in canonical ABI ID order (`1..=6`).
    pub const ALL: [Self; 6] = [
        Self::Character,
        Self::Ui,
        Self::Economy,
        Self::NpcSocial,
        Self::Combat,
        Self::World,
    ];

    /// Returns the canonical lowercase manifest key for this domain.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Character => "character",
            Self::Ui => "ui",
            Self::Economy => "economy",
            Self::NpcSocial => "npc_social",
            Self::Combat => "combat",
            Self::World => "world",
        }
    }

    /// Returns the packed C ABI domain vtable version (`0.1` experimental in Phase 0).
    #[must_use]
    pub const fn abi_version_packed(self) -> u32 {
        let _ = self;
        FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1
    }
}

impl fmt::Display for DomainId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DomainId {
    type Err = BridgeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "character" => Ok(Self::Character),
            "ui" => Ok(Self::Ui),
            "economy" => Ok(Self::Economy),
            "npc_social" => Ok(Self::NpcSocial),
            "combat" => Ok(Self::Combat),
            "world" => Ok(Self::World),
            other => Err(BridgeError::InvalidArgument {
                param: "domain_id",
                reason: format!("unknown RPG domain '{other}'"),
            }),
        }
    }
}

impl From<FablexDomainId> for DomainId {
    fn from(value: FablexDomainId) -> Self {
        match value {
            FablexDomainId::Character => Self::Character,
            FablexDomainId::Ui => Self::Ui,
            FablexDomainId::Economy => Self::Economy,
            FablexDomainId::NpcSocial => Self::NpcSocial,
            FablexDomainId::Combat => Self::Combat,
            FablexDomainId::World => Self::World,
        }
    }
}

impl From<DomainId> for FablexDomainId {
    fn from(value: DomainId) -> Self {
        match value {
            DomainId::Character => Self::Character,
            DomainId::Ui => Self::Ui,
            DomainId::Economy => Self::Economy,
            DomainId::NpcSocial => Self::NpcSocial,
            DomainId::Combat => Self::Combat,
            DomainId::World => Self::World,
        }
    }
}

/// Engine or RPG hook interception point accepted by [`crate::EngineBridge::register_callback`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookPoint {
    /// Fired before world initialization completes.
    WorldPreInit,
    /// Fired once the game world is loaded and ready.
    WorldReady,
    /// Fired once per game frame tick.
    Tick,
    /// Fired when resolving a virtual asset path.
    AssetResolve,
    /// Fired during DX12 overlay UI rendering.
    UiRender,
    /// Fired when a native game menu opens or closes.
    MenuEvent,
    /// Fired when populating a shop's inventory.
    ShopPopulate,
    /// Fired during item buy/sell price calculation.
    PriceCalc,
    /// Fired when computing property rent or wages.
    PropertyRent,
    /// Fired when computing job or mini-game rewards.
    JobReward,
    /// Fired on NPC daily routine transitions.
    NpcRoutine,
    /// Fired on NPC affinity/relationship changes.
    NpcRelationship,
    /// Fired during combat damage calculation.
    CombatDamage,
    /// Fired when upgrading a Will spell.
    SpellUpgrade,
    /// Fired when evaluating a combat finisher.
    CombatFinisher,
    /// Fired when spawning a combat encounter wave.
    EncounterSpawn,
    /// Fired when a quest changes stage.
    QuestStageChanged,
    /// Fired when evaluating a Demon Door unlock.
    DemonDoor,
    /// Fired when streaming a world region in or out.
    RegionStream,
    /// Fired when loading a save slot and its `.fablex` co-save.
    SaveLoad,
    /// Fired when writing a save slot and its `.fablex` co-save.
    SaveWrite,
    /// Custom extension hook point for plugins and tests.
    Custom(String),
}

impl fmt::Display for HookPoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WorldPreInit => f.write_str("world_pre_init"),
            Self::WorldReady => f.write_str("world_ready"),
            Self::Tick => f.write_str("tick"),
            Self::AssetResolve => f.write_str("asset_resolve"),
            Self::UiRender => f.write_str("ui_render"),
            Self::MenuEvent => f.write_str("menu_event"),
            Self::ShopPopulate => f.write_str("shop_populate"),
            Self::PriceCalc => f.write_str("price_calc"),
            Self::PropertyRent => f.write_str("property_rent"),
            Self::JobReward => f.write_str("job_reward"),
            Self::NpcRoutine => f.write_str("npc_routine"),
            Self::NpcRelationship => f.write_str("npc_relationship"),
            Self::CombatDamage => f.write_str("combat_damage"),
            Self::SpellUpgrade => f.write_str("spell_upgrade"),
            Self::CombatFinisher => f.write_str("combat_finisher"),
            Self::EncounterSpawn => f.write_str("encounter_spawn"),
            Self::QuestStageChanged => f.write_str("quest_stage_changed"),
            Self::DemonDoor => f.write_str("demon_door"),
            Self::RegionStream => f.write_str("region_stream"),
            Self::SaveLoad => f.write_str("save_load"),
            Self::SaveWrite => f.write_str("save_write"),
            Self::Custom(name) => write!(f, "custom:{name}"),
        }
    }
}

/// Flow-control decision returned by hook callbacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookControl {
    /// Continue invoking remaining callbacks in priority order.
    #[default]
    Continue,
    /// Stop invoking remaining callbacks while still allowing the engine action.
    StopPropagation,
    /// Stop invoking remaining callbacks and mark the event as cancelled.
    Cancel,
}

/// Typed field value stored in [`HookContext::data`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum HookValue {
    /// Boolean value.
    Bool(bool),
    /// Signed 64-bit integer value.
    Int(i64),
    /// 64-bit floating-point value.
    Float(f64),
    /// UTF-8 string value.
    String(String),
    /// 3D single-precision floating-point vector.
    Vec3([f32; 3]),
}

impl From<bool> for HookValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<i64> for HookValue {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<i32> for HookValue {
    fn from(value: i32) -> Self {
        Self::Int(i64::from(value))
    }
}

impl From<f64> for HookValue {
    fn from(value: f64) -> Self {
        Self::Float(value)
    }
}

impl From<f32> for HookValue {
    fn from(value: f32) -> Self {
        Self::Float(f64::from(value))
    }
}

impl From<String> for HookValue {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<&str> for HookValue {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

impl From<[f32; 3]> for HookValue {
    fn from(value: [f32; 3]) -> Self {
        Self::Vec3(value)
    }
}

/// Mutable invocation context passed to callbacks registered on an [`crate::EngineBridge`].
#[derive(Debug, Clone, PartialEq)]
pub struct HookContext {
    /// The hook point currently being dispatched.
    pub hook_point: HookPoint,
    /// Elapsed frame delta time in seconds (`0.0` for non-tick hooks).
    pub dt_seconds: f32,
    /// Optional `mod_id` that initiated or triggered the hook.
    pub source_mod: Option<String>,
    /// Optional virtual path associated with the hook (e.g., `AssetResolve`).
    pub vpath: Option<VPath>,
    /// Arbitrary typed key/value payload mutated across priority-ordered callbacks.
    pub data: BTreeMap<String, HookValue>,
    /// Set to `true` when any callback returns [`HookControl::Cancel`].
    pub cancelled: bool,
}

impl HookContext {
    /// Creates a new [`HookContext`] for `hook_point`.
    #[must_use]
    pub fn new(hook_point: HookPoint) -> Self {
        Self {
            hook_point,
            dt_seconds: 0.0,
            source_mod: None,
            vpath: None,
            data: BTreeMap::new(),
            cancelled: false,
        }
    }

    /// Creates a [`HookContext`] pre-populated for [`HookPoint::Tick`].
    #[must_use]
    pub fn tick(dt_seconds: f32) -> Self {
        Self {
            hook_point: HookPoint::Tick,
            dt_seconds,
            source_mod: None,
            vpath: None,
            data: BTreeMap::new(),
            cancelled: false,
        }
    }

    /// Attaches a `source_mod` identifier.
    #[must_use]
    pub fn with_source_mod(mut self, mod_id: impl Into<String>) -> Self {
        self.source_mod = Some(mod_id.into());
        self
    }

    /// Attaches a virtual asset path.
    #[must_use]
    pub fn with_vpath(mut self, vpath: VPath) -> Self {
        self.vpath = Some(vpath);
        self
    }

    /// Inserts a typed field into [`Self::data`] using builder syntax.
    #[must_use]
    pub fn with_field(mut self, key: impl Into<String>, value: impl Into<HookValue>) -> Self {
        self.data.insert(key.into(), value.into());
        self
    }

    /// Looks up a field in [`Self::data`].
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&HookValue> {
        self.data.get(key)
    }

    /// Sets or updates a field in [`Self::data`].
    pub fn set(&mut self, key: impl Into<String>, value: impl Into<HookValue>) {
        self.data.insert(key.into(), value.into());
    }

    /// Reads a boolean field from [`Self::data`], if present and of type `Bool`.
    #[must_use]
    pub fn get_bool(&self, key: &str) -> Option<bool> {
        match self.data.get(key) {
            Some(HookValue::Bool(v)) => Some(*v),
            _ => None,
        }
    }

    /// Reads an `i64` field from [`Self::data`], if present and of type `Int`.
    #[must_use]
    pub fn get_i64(&self, key: &str) -> Option<i64> {
        match self.data.get(key) {
            Some(HookValue::Int(v)) => Some(*v),
            _ => None,
        }
    }

    /// Reads an `f64` field from [`Self::data`], if present and of type `Float`.
    #[must_use]
    pub fn get_f64(&self, key: &str) -> Option<f64> {
        match self.data.get(key) {
            Some(HookValue::Float(v)) => Some(*v),
            _ => None,
        }
    }

    /// Reads a string slice field from [`Self::data`], if present and of type `String`.
    #[must_use]
    pub fn get_str(&self, key: &str) -> Option<&str> {
        match self.data.get(key) {
            Some(HookValue::String(v)) => Some(v.as_str()),
            _ => None,
        }
    }
}

/// Thread-safe callback closure registered with [`crate::EngineBridge::register_callback`].
pub type CallbackFn = Arc<dyn Fn(&mut HookContext) -> HookControl + Send + Sync>;
