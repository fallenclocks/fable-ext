//! Windows x64 ForzaTech engine bridge: permanent `ArcSwap` hook multiplexers,
//! USVFS-safe VFS overrides, DX12 ImGui overlay (SDR/HDR10/scRGB), and recon mode.
//!
//! Phase 0 M1 workspace-resolution placeholder; full implementation lands in M5.

/// Workspace crate identifier placeholder (populated in M5).
pub const CRATE_NAME: &str = "forzatech-bridge";

/// Direct internal workspace dependencies locked for M5 implementation.
pub const WORKSPACE_DEPS: &[&str] = &[fablex_abi::CRATE_NAME, fablex_bridge_api::CRATE_NAME];

/// Verifies `forzatech-formats` link in the M5 bridge skeleton.
pub fn format_detection_ready() -> bool {
    forzatech_formats::detect_format(&[], None) == forzatech_formats::AssetFormat::Unknown
}
