//! FableExt runtime stage (`fablex_core.dll`): 10-step boot sequence, Tier 1/2/3 loader,
//! MSVC C SEH attribution shim, and USVFS-safe polling hot-reloader.
//!
//! Phase 0 M1 workspace-resolution placeholder; full runtime implementation lands in M5.

/// Workspace crate identifier placeholder (populated in M5).
pub const CRATE_NAME: &str = "fablex-stage";

/// Direct internal workspace dependencies locked for M5 implementation.
pub const WORKSPACE_DEPS: &[&str] = &[
    fablex_abi::CRATE_NAME,
    fablex_sdk::CRATE_NAME,
    fablex_bridge_api::CRATE_NAME,
    fablex_scene::CRATE_NAME,
    fablex_script::CRATE_NAME,
    forzatech_bridge::CRATE_NAME,
];
