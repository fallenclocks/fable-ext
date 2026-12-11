//! Runtime configuration and `FX-E310` safe-mode diagnostics for `forzatech-bridge`.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use fablex_bridge_api::GameBuildInfo;
use serde::{Deserialize, Serialize};
use tracing::warn;

/// Structured diagnostic code emitted when safe mode disables the DX12 ImGui overlay.
pub const FX_E310_CODE: &str = "FX-E310";

/// Configuration governing `forzatech-bridge` runtime hooks, overlay, VFS, and recon mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeConfig {
    /// Controls whether the DX12 ImGui overlay is enabled. Off by default until the overlay
    /// is verified on real hardware (AMD, frame generation); the stage logs `FX-E310` only
    /// when it was turned off on purpose.
    pub overlay_enabled: bool,
    /// The overlay was turned off on purpose (safe mode or explicit `overlay_enabled = false`);
    /// the bridge logs `FX-E310` only in that case.
    #[serde(default)]
    pub overlay_safe_mode: bool,
    /// Enables Recon Mode logging to `FableExtMods/_runtime/logs/recon.log`.
    pub recon_enabled: bool,
    /// Controls whether USVFS-safe VFS hooks (`CreateFileW`) are installed on Windows.
    pub vfs_hooks_enabled: bool,
    /// Controls whether DXGI / DX12 / MinHook detours are installed on Windows.
    pub dx12_hooks_enabled: bool,
    /// Active mods root directory (`FableExtMods` or CI test `--mods-dir`).
    pub mods_dir: Option<PathBuf>,
    /// Target executable metadata reported by `EngineBridge::build_info`.
    pub build_info: GameBuildInfo,
    /// Fallback fonts for non-Latin text in the overlay.
    #[serde(default)]
    pub overlay_fonts: OverlayFontConfig,
    /// Run the swapchain and file-open hooks through Sledgehammer's `sledgehammer-io`
    /// instead of FableExt's own detours (`[core] runtime = "sledgehammer"`). Same
    /// callbacks, same order; FableExt's own detours stay compiled in as the default.
    #[serde(default)]
    pub sledgehammer_io: bool,
}

/// `[ui]` overlay font settings (see `overlay_fonts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OverlayFontConfig {
    /// Merge system fonts for non-Latin scripts into the atlas (`[ui] fallback_fonts`).
    pub fallback_fonts: bool,
    /// A font file merged first, for every script (`[ui] fallback_font_path`).
    pub extra_font: Option<PathBuf>,
    /// Where system fonts are looked up; `None` means `%WINDIR%\Fonts`.
    pub fonts_dir: Option<PathBuf>,
}

impl Default for OverlayFontConfig {
    fn default() -> Self {
        Self {
            fallback_fonts: true,
            extra_font: None,
            fonts_dir: None,
        }
    }
}

impl Default for BridgeConfig {
    fn default() -> Self {
        Self {
            overlay_enabled: false,
            overlay_safe_mode: false,
            recon_enabled: false,
            vfs_hooks_enabled: true,
            dx12_hooks_enabled: true,
            mods_dir: None,
            build_info: GameBuildInfo::default(),
            overlay_fonts: OverlayFontConfig::default(),
            sledgehammer_io: false,
        }
    }
}

/// Emits a structured `FX-E310` diagnostic to tracing, stderr, and `_runtime/logs/fablex.jsonl`.
pub fn emit_safe_mode_fx_e310(mods_dir: Option<&Path>, reason: &str) {
    warn!(
        code = FX_E310_CODE,
        reason, "[FX-E310] DX12 ImGui overlay disabled by safe mode: {reason}"
    );
    eprintln!("[FX-E310] DX12 ImGui overlay disabled by safe mode: {reason}");

    let Some(dir) = mods_dir else {
        return;
    };
    let logs_dir = dir.join("_runtime").join("logs");
    if fs::create_dir_all(&logs_dir).is_err() {
        return;
    }
    let log_file = logs_dir.join("fablex.jsonl");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(log_file) {
        let entry = serde_json::json!({
            "code": FX_E310_CODE,
            "level": "warn",
            "component": "forzatech-bridge",
            "message": format!("DX12 ImGui overlay disabled by safe mode: {reason}"),
        });
        let _ = writeln!(f, "{entry}");
    }
}

/// Inspects process environment variables and command-line arguments for safe mode (`--mode safe-mode` or `FABLEX_SAFE_MODE=1`).
#[must_use]
pub fn detect_safe_mode_from_env_and_args() -> bool {
    if let Ok(val) = std::env::var("FABLEX_SAFE_MODE") {
        let trimmed = val.trim();
        if trimmed == "1" || trimmed.eq_ignore_ascii_case("true") {
            return true;
        }
    }
    let mut prev_mode = false;
    for arg in std::env::args() {
        if prev_mode {
            if arg.eq_ignore_ascii_case("safe-mode") {
                return true;
            }
            prev_mode = false;
            continue;
        }
        if arg == "--mode" {
            prev_mode = true;
        } else if let Some(val) = arg.strip_prefix("--mode=") {
            if val.eq_ignore_ascii_case("safe-mode") {
                return true;
            }
        }
    }
    false
}
