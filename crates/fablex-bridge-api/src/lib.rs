//! Engine-agnostic [`EngineBridge`], capability-gated [`FableRpgBridge`], six
//! `0.x-experimental` RPG domain traits, schema-aligned [`VPath`], IDA [`BytePattern`],
//! and deterministic [`MockEngineBridge`] for FableExt.
//!
//! This crate forbids `unsafe` code completely and has zero OS, DX12, or
//! `forzatech-formats` dependencies.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod bridge;
pub mod domains;
pub mod error;
pub mod gameplay;
pub mod mock;
pub mod pattern;
pub mod types;
pub mod vpath;

/// Canonical workspace crate name for `fablex-bridge-api`.
pub const CRATE_NAME: &str = "fablex-bridge-api";

pub use bridge::{EngineBridge, FableRpgBridge};
pub use domains::{
    CharacterSlot, CombatDamageCallback, CombatDamageEvent, CombatFinisherCallback,
    CombatFinisherEvent, DamageKind, DemonDoorCallback, DemonDoorEvent, EncounterSpawnCallback,
    EncounterSpawnEvent, FableCharacterBridge, FableCombatBridge, FableEconomyBridge,
    FableNpcSocialBridge, FableUiBridge, FableWorldBridge, InputCaptureState, JobRewardCallback,
    JobRewardEvent, MenuEvent, MenuEventCallback, MenuEventKind, NpcRelationshipCallback,
    NpcRelationshipEvent, NpcRoutineCallback, NpcRoutineEvent, PriceCalcCallback, PriceCalcEvent,
    PropertyRentCallback, PropertyRentEvent, QuestStageCallback, QuestStageEvent,
    RegionStreamCallback, RegionStreamEvent, ShopPopulateCallback, ShopPopulateEvent,
    ShopStockEntry, SpellUpgradeCallback, SpellUpgradeEvent, UiDrawCallback, UiDrawContext,
    WardrobeItem,
};
pub use error::{
    BridgeError, BridgeResult, ERROR_CODE_DEVICE_REMOVED, ERROR_CODE_OVERLAY_DISABLED,
    ERROR_CODE_SIGNATURE_UNRESOLVED,
};
pub use fablex_abi::FablexDomainId;
pub use gameplay::{
    GameplayBridge, GameplayIdEntry, GameplayIdKind, InMemoryGameplayBridge, PLACEHOLDER_ITEM_IDS,
    PLACEHOLDER_STAT_IDS,
};
pub use mock::{
    MockCharacterBridge, MockCombatBridge, MockEconomyBridge, MockEngineBridge,
    MockNpcSocialBridge, MockUiBridge, MockWorldBridge, MountedOverride,
};
pub use pattern::BytePattern;
pub use types::{
    CallbackFn, CallbackHandle, DomainId, EntityHandle, GameBuildInfo, HookContext, HookControl,
    HookPoint, HookValue, OverrideHandle, OverrideSource, UiPanelHandle,
};
pub use vpath::VPath;
