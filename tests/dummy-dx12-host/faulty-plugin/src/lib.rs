//! Deliberate Tier 3 native plugin fault fixture for `dummy-dx12-host --mode seh-crash`.
//!
//! Phase 0 M1 workspace-resolution placeholder; full C-ABI plugin fixture lands in M5.

/// Workspace crate identifier placeholder (populated in M5).
pub const CRATE_NAME: &str = "faulty-test-plugin";

/// Direct internal workspace dependencies locked for M5 implementation.
pub const WORKSPACE_DEPS: &[&str] = &[fablex_abi::CRATE_NAME];
