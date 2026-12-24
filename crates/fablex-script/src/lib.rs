//! Sandboxed per-mod Lua 5.4 runtime with memory/instruction quotas (`FX-E402`),
//! per-mod syntax/runtime quarantine (`FX-E401`), cross-VM `fablex.events` bus,
//! `0.x-experimental` RPG domain bindings, atomic `reload_mod`, `fablex_api.lua`
//! LuaLS type stub generation and the matching `fablex_api.json` API reference.
//!
//! This crate forbids `unsafe` code completely and has zero Win32, DirectX 12,
//! or `fablex-formats` dependencies.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod action_marks;
pub mod actuators;
pub mod api_docs;
pub mod api_json;
mod bindings;
pub mod callback_names;
mod character;
mod character_lua;
pub mod codegen;
pub mod console;
mod content_lua;
mod crash_locals;
pub mod deprecation;
mod describe;
pub mod events;
pub mod explorer_text;
pub mod frame;
mod gameplay;
mod history;
pub mod hook_calls;
pub mod host;
pub mod interop;
mod interop_lua;
mod leases_lua;
mod library_guard;
mod lua_gate;
mod lua_pattern;
mod lua_windows;
pub mod mod_config;
pub mod morphs;
mod morphs_lua;
mod pipeline_lua;
mod records_lua;
mod runtime;
mod sandbox;
mod scheduler;
pub mod stability;
mod string_guard;
pub mod syntax;
pub mod test_runner;

/// Canonical workspace crate name for `fablex-script`.
pub const CRATE_NAME: &str = "fablex-script";

/// Direct internal workspace dependencies locked for `fablex-script`.
pub const WORKSPACE_DEPS: &[&str] = &[
    fablex_abi::CRATE_NAME,
    fablex_sdk::CRATE_NAME,
    fablex_bridge_api::CRATE_NAME,
    fablex_scene::CRATE_NAME,
    fablex_character::CRATE_NAME,
    fablex_addrlib::CRATE_NAME,
];

pub use api_json::{generate_api_json, lua_api, LuaApi};
pub use callback_names::{scan_unused_callbacks, LIFECYCLE_CALLBACKS};
pub use character::CharacterStats;
pub use codegen::generate_luals_stubs;
pub use console::{Console, ConsoleView, IdEntry, IdSource, IdStatus};
pub use crash_locals::LOCALS_HEADER;
pub use deprecation::{Deprecation, DEPRECATED_LUA_API};
pub use events::{
    is_reserved_topic, ActorFilter, ActorSubject, EventBus, EventEmitError, EventHandlerFn,
    GAME_CLOSING_TOPIC, MAX_EVENT_DISPATCH_DEPTH,
};
pub use frame::{
    Fault, FrameEvent, FrameReport, FrameSettings, ModFrameStats, Supervisor, SupervisorAction,
    SupervisorPolicy, SupervisorState,
};
pub use gameplay::TIME_SKIPPED_TOPIC;
pub use history::{
    clip_text, BoundedHistory, HistoryBatch, TextWeight, MAX_CONSOLE_LOG_BYTES,
    MAX_CONSOLE_LOG_LINES, MAX_DIAGNOSTIC_BYTES, MAX_DIAGNOSTIC_FIELD_BYTES, MAX_LOG_MESSAGE_BYTES,
    MAX_RETAINED_DIAGNOSTICS,
};
pub use hook_calls::HookCallStats;
pub use host::{default_entry_script, ScriptHost, ScriptHostOptions};
pub use interop::{InterfaceInfo, InteropError, InteropInvoker, InteropRegistry, ProviderKind};
pub use lua_windows::{MAX_WIDGETS_PER_WINDOW, MAX_WINDOWS_PER_MOD};
pub use mod_config::{
    ConfigChangeSource, ConfigSetError, ModSettings, CONFIG_CHANGED_TOPIC,
    DEFAULT_CONFIG_WRITE_DEBOUNCE,
};
pub use morphs::{
    MorphCurve, MorphError, MorphHost, MorphStats, MorphStatus, MorphWrite, MORPHS_CAPABILITY,
};
pub use runtime::{ModVmStatus, NativeStates, ScriptLogEntry};
pub use scheduler::MAX_PENDING_PER_MOD;
pub use stability::{namespace_stability, LuaApiStability};
pub use syntax::{check_lua_syntax, check_mod_scripts};
pub use test_runner::LuaTestCaseResult;
