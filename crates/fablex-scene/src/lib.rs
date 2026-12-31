//! Core scene orchestration for FableExt: structured `FX-E*` diagnostics,
//! MO2/standalone load-order solver, engine-agnostic `DataDocument` keyed-path
//! patch engine + provenance tracer, `ArcSwap` callback multiplexer, VFS overlay
//! registry, and LIFO transactional rollback log.
//!
//! This crate forbids `unsafe` code completely and has zero Win32, DirectX 12,
//! or `fablex-formats` dependencies.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod bisect;
pub mod check;
pub mod config_keys;
pub mod content;
pub mod content_ids;
pub mod data_doc;
pub mod default_config;
pub mod diagnostics;
pub mod dll_deps;
pub mod live_link;
pub mod load_order;
pub mod manifest;
pub mod multiplexer;
pub mod patch;
pub mod patch_plan;
pub mod pipeline;
pub mod plugin_crashes;
pub mod quest;
pub mod required_ids;
pub mod rollback;
pub mod safety_config;
pub mod selector;
pub mod solver;
pub mod spatial;
pub mod vfs;

/// Canonical workspace crate name for `fablex-scene`.
pub const CRATE_NAME: &str = "fablex-scene";

/// Direct internal workspace dependencies locked for `fablex-scene`.
pub const WORKSPACE_DEPS: &[&str] = &[
    fablex_abi::CRATE_NAME,
    fablex_sdk::CRATE_NAME,
    fablex_spatial::CRATE_NAME,
    fablex_bridge_api::CRATE_NAME,
    fablex_addrlib::CRATE_NAME,
];

pub use bisect::{
    rank_suspects, BisectHistoryEntry, BisectOutcome, BisectSessionState, BisectSuspectScore,
    BisectVerdict, BISECT_STATE_SCHEMA,
};
pub use check::{check_mods_dir, SceneCheckOptions, SceneCheckOutcome};
pub use content::{
    additive_owner, additive_vpath, ContentKind, ContentRecord, ContentRegistry, ADDITIVE_ROOT,
    CONTENT_DIR, NEW_ASSETS_DIR,
};
pub use content_ids::{
    fnv1a64, AllocError, ContentIdLedger, IdScheme, LedgerEntry, LedgerMismatch, RawIdRange,
    SchemeReallocation, KIND_ITEM, LEDGER_FILE, LEDGER_VERSION, LEDGER_VERSION_V1,
};
pub use data_doc::{
    apply_add, apply_clamp, apply_multiply, attr_map_from_patch_json, coerce_json_value,
    data_node_from_patch_json, is_numeric_or_vec3_json, is_scalar_or_vec3_json, is_valid_ident,
    parse_numeric_operand, CoercionError, DataDocument, DataNode, NodeOrigin, NumericOperand,
    TypedValue, ValueType,
};
pub use default_config::{ensure_default_fablex_toml, DEFAULT_FABLEX_TOML};
pub use diagnostics::{
    CheckReport, Diagnostic, DiagnosticSummary, ErrorCategory, ErrorCode, GameFilesChecked,
    NotChecked, ParseErrorCodeError, Severity,
};
pub use load_order::{
    LoadOrderEntry, LoadOrderFile, LoadOrderGenerator, LOAD_ORDER_SCHEMA_VERSION,
};
pub use manifest::{
    is_valid_contract_name, is_valid_interface_name, parse_semver_req, parse_strict_semver,
    split_interface_name, AbiVersion, CoSaveManifestConfig, ContentRating, ContractsManifestConfig,
    LuaLimits, ManifestParseOptions, ModManifest, ModTrustLevel, TiersConfig,
    DEFAULT_LUA_MAX_INSTRUCTIONS_PER_CALL, DEFAULT_LUA_MAX_INSTRUCTIONS_PER_TICK,
    DEFAULT_LUA_MAX_MEMORY_BYTES, DEFAULT_LUA_MAX_RUN_MS, MANIFEST_SCHEMA_VERSION,
    MAX_INTERFACE_ENTRIES, MAX_LUA_RUN_MS, MIN_LUA_MAX_INSTRUCTIONS_PER_CALL,
    MIN_LUA_MAX_INSTRUCTIONS_PER_TICK, MIN_LUA_MAX_MEMORY_BYTES,
};
pub use multiplexer::CallbackMultiplexer;
pub use patch::{
    is_valid_config_key, load_mod_config_json, lookup_config_json, AttrEqualsGuard, ConfigGuard,
    ModIdOrList, ModPatch, OnMissing, PatchApplyResult, PatchDocument, PatchEngine, PatchOpKind,
    PatchOperation, ProvenanceStep, ProvenanceTrace, WhenGuard, PATCH_SCHEMA_VERSION,
};
pub use patch_plan::{
    CellRef, PatchPlan, PatchTarget, PlannedCell, PlannedContribution, PlannedOp,
    PlannedStructuralOp, SelectError, StructuralOutcome, WriteError, PATCH_PLAN_SCHEMA,
};
pub use pipeline::{
    ClampFn, NumberFn, PipelineCallback, PipelineError, PipelineHandle, PipelineOutcome,
    PipelineRegistry, PipelineTraceEntry, PostCommitFn, ValidateDecision, ValidateFn,
    MAX_TRACES_PER_SEAM, STACK_CONTRIBUTION_CAP,
};
pub use quest::{
    collect_quest_graphs, collect_quest_graphs_for_package, CollectedQuestGraphs,
    QuestActuatorCall, QuestAttachment, QuestAttachmentKind, QuestGraphDocument, QuestGraphEngine,
    QuestGraphRegistry, QuestStateSpec, QuestStepOutcome, QuestTransition, RegisteredQuestGraph,
    MAX_QUEST_ATTACHMENTS, MAX_QUEST_STATES, MAX_STATE_ITEMS, QUESTS_DIR, QUEST_GRAPH_SCHEMA,
};
pub use rollback::{RollbackReport, TransactionLog};
pub use selector::{
    get_node_by_indices, get_node_by_indices_mut, AttrPredicate, KeyedPath, PathSegment,
};
pub use solver::{
    discover_mods_dir, discover_mods_dir_with_options, generate_valid_load_orders,
    parse_game_build_semver, DiscoveredMods, LoadOrderInput, LoadOrderSolver, ModCandidate,
    ResolvedMod, SolveOptions, SolvedLoadOrder, PHASE0_DOMAIN_VERSION,
};
pub use spatial::{
    collect_spatial_deltas, collect_spatial_deltas_for_package, split_spatial_namespaced_id,
    CollectedSpatialDeltas, RegionSpatialPlan, ResolvedSpatialAdd, ResolvedSpatialMove,
    SpatialAddObject, SpatialDeltaDocument, SpatialDeltaRegistry, SpatialIssue, SpatialIssueKind,
    SpatialMoveObject, SpatialTransform, MAX_SPATIAL_OPS_PER_KIND, SPATIAL_DELTA_SCHEMA, WORLD_DIR,
};
pub use vfs::{VfsLayer, VfsRegistry};
