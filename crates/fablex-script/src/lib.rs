//! Sandboxed per-mod Lua 5.4 runtime with memory/instruction quotas, quarantine,
//! cross-VM `fablex.events` bus, atomic hot-reload, and `fablex_api.lua` generation.
//!
//! Phase 0 M1 workspace-resolution placeholder; full implementation lands in M3.

/// Workspace crate identifier placeholder (populated in M3).
pub const CRATE_NAME: &str = "fablex-script";

/// Direct internal workspace dependencies locked for M3 implementation.
pub const WORKSPACE_DEPS: &[&str] = &[
    fablex_abi::CRATE_NAME,
    fablex_sdk::CRATE_NAME,
    fablex_bridge_api::CRATE_NAME,
    fablex_scene::CRATE_NAME,
];
