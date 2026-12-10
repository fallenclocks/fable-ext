//! Core scene orchestration: load-order solver, engine-agnostic `DataDocument` patch engine,
//! provenance tracer, `ArcSwap` callback multiplexer, VFS registry, and rollback log.
//!
//! Phase 0 M1 workspace-resolution placeholder; full implementation lands in M3.

/// Workspace crate identifier placeholder (populated in M3).
pub const CRATE_NAME: &str = "fablex-scene";

/// Direct internal workspace dependencies locked for M3 implementation.
pub const WORKSPACE_DEPS: &[&str] = &[
    fablex_abi::CRATE_NAME,
    fablex_sdk::CRATE_NAME,
    fablex_bridge_api::CRATE_NAME,
];
