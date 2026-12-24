//! Engine-agnostic [`EngineBridge`], capability-gated [`FableRpgBridge`], six
//! `0.x-experimental` RPG domain traits, schema-aligned [`VPath`], IDA [`BytePattern`],
//! the host-owned [`OverlayUiRegistry`], and (behind the `mock` feature) the deterministic
//! `MockEngineBridge` used by tests and the CLI. Release builds of the runtime never enable
//! `mock`.
//!
//! This crate forbids `unsafe` code completely and has zero OS, DX12, or
//! `fablex-formats` dependencies.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod actors;
pub mod actuators;
pub mod breadcrumbs;
pub mod bridge;
pub mod capabilities;
pub mod content;
pub mod contract;
pub mod domains;
pub mod error;
pub mod explorer;
pub mod gameplay;
pub mod leases;
#[cfg(any(test, feature = "mock"))]
pub mod mock;
#[cfg(any(test, feature = "mock"))]
pub mod mock_actors;
pub mod mod_side;
pub mod overlay_ui;
pub mod pattern;
pub mod plugin_input;
pub mod recording;
pub mod records;
pub mod save_boundary;
pub mod seams;
pub mod types;
pub mod value_pipeline;
pub mod vpath;
pub mod widgets;

/// Canonical workspace crate name for `fablex-bridge-api`.
pub const CRATE_NAME: &str = "fablex-bridge-api";

pub use actors::{
    ActorEvent, ActorEventKind, ActorFacts, ActorHandle, ActorWorld, AgeClass, EquippedItem,
    ACTOR_TOPIC_PREFIX,
};
pub use actuators::{
    adjust_gold_result, execute_gameplay_actuator, gameplay_actuators, validate_actuator_request,
    ActuatorBridge, ActuatorKind, ActuatorOutcome, ActuatorRefusalReason, ActuatorRequest,
    ActuatorStatus, PersistenceClass, GOLD_ITEM_ID, MAX_GOLD_DELTA, MAX_TOAST_BYTES,
};
pub use bridge::{EngineBridge, FableRpgBridge};
pub use capabilities::{
    is_valid_capability_name, CapabilityInfo, CapabilitySet, CORE_CAPABILITIES, KNOWN_CAPABILITIES,
};
#[cfg(any(test, feature = "mock"))]
pub use content::MockContentBridge;
pub use content::{
    begin_isolated_save, finish_isolated_save, restore_isolated_on_load, run_isolated_save,
    ContentBridge, IdScheme, ItemRegistration, PersistedModItem, PersistenceBridge, RawIdRange,
    CAPABILITY_CONTENT_ITEMS, CAPABILITY_COSAVE_ISOLATION, PLACEHOLDER_CONTENT_RANGE,
};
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
    ERROR_CODE_SIGNATURE_AMBIGUOUS, ERROR_CODE_SIGNATURE_UNRESOLVED,
};
pub use explorer::{
    parse_address, undecorate_type_name, Explorer, ExplorerId, ExplorerIdKind, FieldReading,
    FieldValue, InstanceRef, KnownField, MemoryAccess, ObjectView, TypeDetail, TypeSummary,
    ValueType, VtableSlot, WordReading, MAX_INSPECT_BYTES,
};
pub use fablex_abi::FablexDomainId;
pub use gameplay::{
    GameplayBridge, GameplayIdEntry, GameplayIdKind, GameplayOp, InMemoryGameplayBridge, TimeSkip,
    TimeSkipReason, PLACEHOLDER_ITEM_IDS, PLACEHOLDER_STAT_IDS,
};
pub use leases::{
    builtin_lease_kind, HideIntent, LeaseCallback, LeaseEffects, LeaseError, LeaseGrant, LeaseInfo,
    LeaseKey, LeaseKindInfo, LeasePriority, LeaseReleaseReason, LeaseReleased, LeaseRequest,
    LeaseScope, LeaseService, LeaseToken, BUILTIN_LEASE_KINDS, CAPABILITY_LEASE_AI_PAUSE,
    CAPABILITY_LEASE_EQUIPMENT_HIDE,
};
#[cfg(any(test, feature = "mock"))]
pub use mock::{
    MockCharacterBridge, MockCombatBridge, MockEconomyBridge, MockEngineBridge, MockLeaseEffects,
    MockNpcSocialBridge, MockUiBridge, MockWorldBridge, MountedOverride,
};
#[cfg(any(test, feature = "mock"))]
pub use mock_actors::{MockActorSpec, MockActorWorld, MockWorldSave};
pub use mod_side::ModSide;
pub use overlay_ui::{OpenWindow, OverlayUiRegistry};
pub use pattern::BytePattern;
pub use plugin_input::{CaptureError, InputSignal, PluginInput, WindowInputUse};
pub use recording::{
    encode_flight_records, parse_flight_records, BridgeEvent, FlightRecord, MemoryRecordSink,
    RecordSink, RecordedTimeSkip, RecordingBridge, ReplayBridge, ReplayStep, FLIGHT_RECORD_SCHEMA,
};
pub use records::{InMemoryWorldRecords, RecordKind, RecordValue, WorldRecord, WorldRecords};
pub use save_boundary::{
    level0_save_observer, save_boundary, save_name_matches, AfterSaveCallback, AfterSaveContext,
    BeforeSaveCallback, SaveBoundary, SaveBoundaryContext, SaveBoundaryGuard, SaveBoundaryHandle,
    SaveDirMatcher, SaveDirObserver, SaveFileEventKind, SaveKind, SavesRead,
};
pub use seams::{
    active_pure_seam, builtin_seam, ensure_not_in_pure_phase, enter_pure_phase, is_in_pure_phase,
    is_valid_seam_id, PurePhaseGuard, SeamSpec, SeamStability, BUILTIN_SEAMS, MAX_SEAM_ID_BYTES,
    SEAM_COMBAT_DAMAGE, SEAM_ECONOMY_JOB_REWARD, SEAM_ECONOMY_PRICE, SEAM_ECONOMY_PROPERTY_INCOME,
};
pub use types::{
    CallbackFn, CallbackHandle, DomainId, EntityHandle, GameBuildInfo, HookContext, HookControl,
    HookPoint, HookValue, OverrideHandle, OverrideSource, PersistentActorId, SpillPolicy,
    UiPanelHandle,
};
pub use value_pipeline::{
    format_chain, resolve as resolve_value, Contribution, FixedTrace, Op, Phase,
    PhasedContribution, Rejected, Resolution, TraceSink, ValueDomain, ValuePipeline,
    FLAG_CLAMP_CROSSED, FLAG_DOMAIN_LIMITED, FLAG_NON_FINITE, FLAG_OVERRIDE_SHADOWED,
    FLAG_OVERRIDE_TIE,
};
pub use vpath::VPath;
pub use widgets::{
    keybind_conflicts, reserved_key_uses, CompletionFn, HistoryDirection, HistoryFn,
    InputTextOptions, InputTextResult, KeyChord, KeyChordError, KeyUse, Modifiers, RecordingUi,
    UiWindowHandle, WidgetBody, WidgetUi, WindowDrawCallback, WindowSpec, RESERVED_DEFAULT_KEYS,
};
