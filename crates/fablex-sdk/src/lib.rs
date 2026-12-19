//! Safe Rust SDK wrappers, layered TOML configuration, declarative keybinds, and
//! `<save_slot>.fablex` co-save sidecar helpers for FableExt mods.
//!
//! This crate depends only on `fablex-abi` and cross-platform Rust dependencies, with
//! zero Win32, DirectX 12, or `forzatech-formats` imports.
//!
//! # Threading contract
//!
//! Every plugin entry point (`fablex_plugin_entry`, `on_register`, `on_world_pre_init`,
//! `on_world_ready`, `on_tick`, `on_unload`), event callback, pipeline handler, lease callback,
//! and save/load notification runs on FableExt's **frame thread**. Do not rely on which OS thread
//! that is (today `Present`, switchable to `game.update` via `[boot] tick_source`).
//!
//! Native function detours installed with [`HostApi::hook_install`] run on **whichever game
//! thread invokes the hooked function**. Off the frame thread, [`HostApi::log`],
//! [`HostApi::run_on_frame_thread`] (or [`KeptHost::run_on_frame_thread`]) and read-only queries
//! (`resolve_id`, `resolve_field`, `build_info_json`, `config_toml`, `has_capability`,
//! `query_interface`) are safe to call directly. Calling [`HostApi::emit_event`] from another
//! thread queues delivery onto the frame thread instead of invoking subscribers in place. Other
//! frame-thread-only operations return `FablexStatus::ErrConflict` off-thread; marshal that work
//! back to the frame thread with [`HostApi::run_on_frame_thread`].

#![deny(missing_docs)]

pub mod config;
pub mod config_path;
pub mod config_ui;
pub mod cosave;
pub mod cosave_migration;
#[cfg(feature = "experimental-domains")]
pub mod domains;
pub mod error;
mod ffi;
pub mod field;
mod fs_util;
pub mod host;
pub mod interop;
pub mod keybind;
pub mod leases;
pub mod morphs;
pub mod pairing;
pub mod pipelines;
pub mod plugin;

/// Re-export of the underlying C ABI crate (`fablex-abi`).
pub use fablex_abi as abi;

/// Canonical workspace crate name for `fablex-sdk`.
pub const CRATE_NAME: &str = "fablex-sdk";

pub use config::{
    deep_merge_toml, load_mod_config, save_user_config_override, validate_mod_id, ConfigError,
    MAX_CONFIG_FILE_BYTES, MAX_TOML_MERGE_DEPTH,
};
pub use config_path::{
    changed_leaf_keys, diff_against_defaults, get_dotted, set_dotted, ConfigPathError,
};
pub use config_ui::{
    detect_system_language, language_fallback_chain, normalize_language_tag, ConfigUiDocument,
    ConfigUiError, ConfigUiIssue, ConfigUiTranslation, ConfigValueError, Setting, SettingKind,
    SettingTranslation, TextTranslation, CONFIG_UI_FILE_NAME, CONFIG_UI_SCHEMA_VERSION,
    CONFIG_UI_TRANSLATION_PREFIX,
};
pub use cosave::{
    cosave_path_for_save, crc32_ieee, validate_cosave_slug, validate_namespaced_key, ActorCoSave,
    ActorCoSaveRef, ActorLimits, CoSaveError, CoSaveHeader, CoSaveJournalEntry, CoSaveJournalOp,
    CoSaveStore, EvictedParkedMod, ModLedgerEntry, SaveSweepPolicy, SaveSweepReport,
    SchemaDowngrade, ScopedCoSave, ScopedCoSaveRef, COSAVE_EXTENSION, COSAVE_FLAG_HAS_JOURNAL,
    COSAVE_FLAG_HAS_PARKED, COSAVE_FLAG_PENDING, COSAVE_FORMAT_VERSION, COSAVE_FORMAT_VERSION_V1,
    COSAVE_FORMAT_VERSION_V2, COSAVE_HASH_ALG_SHA256, COSAVE_HEADER_LEN, COSAVE_HEADER_LEN_V1_V2,
    COSAVE_MAGIC, COSAVE_V3_HEADER_LEN, DEFAULT_ACTOR_BYTES_PER_ACTOR, DEFAULT_ACTOR_BYTES_PER_MOD,
    DEFAULT_ORPHAN_KEEP_SAVES, DEFAULT_PARKED_BYTES_MAX, MAX_COSAVE_ACTOR_ENTRIES,
    MAX_COSAVE_ENTRIES, MAX_COSAVE_FILE_BYTES, MAX_COSAVE_JOURNAL_ENTRIES, MAX_COSAVE_KEY_BYTES,
    MAX_COSAVE_SLUG_BYTES, MAX_COSAVE_VALUE_BYTES,
};
pub use cosave_migration::{
    validate_cosave_migrations, CoSaveMigrationError, CoSaveMigrationOp, CoSaveMigrationScope,
    CoSaveMigrationStep, ModMigrationReport, ModMigrationStatus, MAX_COSAVE_MIGRATION_OPS,
    MAX_COSAVE_MIGRATION_STEPS,
};
#[cfg(feature = "experimental-domains")]
pub use domains::{
    CharacterDomain, CharacterDomainClient, CombatDomain, CombatDomainClient, DomainQueries,
    EconomyDomain, EconomyDomainClient, NpcSocialDomain, NpcSocialDomainClient, UiDomain,
    UiDomainClient, WorldDomain, WorldDomainClient,
};
pub use error::SdkError;
pub use fablex_abi::{
    FablexCallbackHandle, FablexCharacterSlot, FablexDamageKind, FablexDomainId,
    FablexEntityHandle, FablexLogLevel, FablexMenuEventKind, FablexStatus, FablexUiPanelHandle,
    FablexVec3,
};
pub use ffi::MAX_HOST_BUFFER_BYTES;
pub use field::{FieldOffset, FieldScalar};
pub use host::{HostActorCoSave, HostApi, HostCoSave, KeptHost, MIN_BASE_HOST_API_SIZE};
pub use interop::InterfaceHandler;
pub use keybind::{KeybindDescriptor, KeybindError, Modifiers};
pub use leases::{LeaseEvent, LeaseGuard, LeasePriority, LeaseSpec};
pub use morphs::{MorphOptions, MorphStatus};
pub use pairing::{
    bind_pending_file, file_modified_unix_ms, hash_file_sha256, pending_cosave_path_for_save,
    unix_now_ms, CoSaveMeta, Finalize, Pairing, PairingInputs, PairingState, SaveHash,
    DEFAULT_CLOCK_SLACK_MS, DEFAULT_MAX_SAVE_DELAY_MS,
};
pub use pipelines::{NativePipelineHandle, PipelineDecision, PipelineEval, PipelinePhase};
pub use plugin::FablexPlugin;

/// Internal macro support items — NOT part of the public API contract.
#[doc(hidden)]
pub mod __private {
    pub use crate::plugin::plugin_entry_impl;
    pub use fablex_abi::{FablexHostApi, FablexPluginVTable, FablexStatus};
}

/// Compiles the Rust examples on the docs pages that show whole plugins, so the pages
/// cannot drift from the SDK. `docs_code_blocks` in `fablex-cli` fails if a page with an
/// `impl FablexPlugin` block is missing here.
#[cfg(doctest)]
mod docs_pages {
    #[doc = include_str!("../../../docs/src/content/docs/cookbook/tier3-native-plugins.md")]
    struct Tier3NativePlugins;
    #[doc = include_str!("../../../docs/src/content/docs/cookbook/expose-a-framework-api.md")]
    struct ExposeAFrameworkApi;
}
