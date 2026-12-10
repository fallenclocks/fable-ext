//! Unified FableExt developer CLI library (`new`, `check --json`, `inspect --trace`,
//! `pack --fomod`, and `codegen`).
//!
//! Phase 0 M1 workspace-resolution placeholder; full CLI implementation lands in M4.

/// Workspace crate identifier placeholder (populated in M4).
pub const CRATE_NAME: &str = "fablex-cli";

/// Direct internal workspace dependencies locked for M4 implementation.
pub const WORKSPACE_DEPS: &[&str] = &[
    fablex_abi::CRATE_NAME,
    fablex_sdk::CRATE_NAME,
    fablex_bridge_api::CRATE_NAME,
    fablex_scene::CRATE_NAME,
    fablex_script::CRATE_NAME,
];

/// Verifies `forzatech-formats` link in the M4 CLI skeleton.
pub fn format_detection_ready() -> bool {
    forzatech_formats::detect_format(&[], None) == forzatech_formats::AssetFormat::Unknown
}
