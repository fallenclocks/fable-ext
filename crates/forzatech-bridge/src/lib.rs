//! Windows x64 ForzaTech runtime bridge, DX12 ImGui overlay, USVFS-safe VFS, and recon mode.

pub mod bridge;
pub mod build_id;
pub mod config;
pub mod dxgi_classify;
pub mod frame;
pub mod game_folder;
pub mod multiplexer;
pub mod original_files;
#[cfg(windows)]
pub mod overlay_fonts;
#[cfg(windows)]
pub mod overlay_imgui;
pub mod overlay_layout;
pub mod overlay_seen;

/// ImGui allows one context per process: tests that create one hold this lock.
#[cfg(all(test, windows))]
pub(crate) static IMGUI_CONTEXT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
pub mod pe_imports;
pub mod recon;
pub mod sh_redirect;
pub mod unwatched_files;
pub mod vfs;

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) mod win32;

pub use bridge::{ForzaTechBridge, OverlayInputStatus};
pub use build_id::{
    gating_build_string, probe_build_identity, probe_current_process, BuildIdentity,
};
pub use config::{
    detect_safe_mode_from_env_and_args, emit_safe_mode_fx_e310, BridgeConfig, OverlayUiConfig,
    FX_E310_CODE,
};
pub use dxgi_classify::{
    classify_swapchain, default_colorspace_for_mode, dxgi_colorspaces, dxgi_formats,
    should_hook_command_queue_type, HdrColorMode, SwapchainColorSpaces,
};
pub use multiplexer::{HookMultiplexer, MultiplexedEntry};
pub use pe_imports::{
    parse_pe64_imports_from_file_bytes, parse_pe64_imports_from_mapped_image, PeImportEntry,
    PeImportTable,
};
pub use recon::{
    compute_triage, ReconEvent, ReconLogger, ReconReport, ReconTriageDecision,
    RECON_REPORT_SCHEMA_VERSION,
};
pub use vfs::{
    normalize_os_path_for_lookup, normalize_vpath_key, tl_in_hook_active, validate_bxml_payload,
    InHookGuard, RedirectIndex, RedirectTarget, VfsMountedEntry, VfsOverrideTable, TL_IN_HOOK,
};

/// Crate identifier constant.
pub const CRATE_NAME: &str = "forzatech-bridge";

/// Workspace dependencies exposed by `forzatech-bridge`.
pub const WORKSPACE_DEPS: &[&str] = &["fablex-abi", "fablex-bridge-api", "fablex-formats"];

/// Copies the running game's main executable image and returns it with its load
/// base, for the address library resolver. `None` off Windows.
#[must_use]
pub fn copy_main_module_image() -> Option<(Vec<u8>, u64)> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        win32::signatures::copy_main_module_image()
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        None
    }
}

/// Copies the image of the library called `name` (lower case) that the running game has loaded,
/// and returns it with its load base and its file. A game can have its libraries in other folders
/// than its EXE, so any folder counts but Windows' own and `mods_dir`. If there are several, the
/// one under `exe_dir` is taken. Never loads a library. From then on the library stays loaded.
/// `None` off Windows.
#[must_use]
pub fn copy_game_library(
    exe_dir: Option<&std::path::Path>,
    mods_dir: &std::path::Path,
    name: &str,
) -> Option<(Vec<u8>, u64, std::path::PathBuf)> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let skip = [std::path::Path::new(&windows), mods_dir];
        win32::signatures::copy_library(exe_dir, &skip, name)
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = (exe_dir, mods_dir, name);
        None
    }
}

/// Calls `visit` with the name, a copy of the loaded image and the load address of the game's EXE,
/// and then of every library loaded from `game_dir`. Skips what is under `mods_dir`, where
/// FableExt and the mods are. Does nothing where there is no game process.
pub fn for_each_game_module(
    game_dir: Option<&std::path::Path>,
    mods_dir: &std::path::Path,
    visit: &mut dyn FnMut(&str, &[u8], u64),
) {
    #[cfg(all(windows, target_arch = "x86_64"))]
    win32::signatures::for_each_game_module(game_dir, mods_dir, visit);
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    let _ = (game_dir, mods_dir, visit);
}

/// Returns whether the ForzaTech binary format bridge is initialized and ready.
#[must_use]
pub fn format_detection_ready() -> bool {
    fablex_formats::detect_format(b"", Some("probe.bxml")) == fablex_formats::AssetFormat::Bxml
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use fablex_bridge_api::{
        BridgeError, BytePattern, EngineBridge, HookContext, HookControl, HookPoint,
        OverrideSource, VPath,
    };
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn dxgi_format_and_queue_classification_matches_spec() {
        assert_eq!(
            classify_swapchain(
                dxgi_formats::R8G8B8A8_UNORM,
                dxgi_colorspaces::RGB_FULL_G22_NONE_P709
            ),
            HdrColorMode::Sdr8
        );
        assert_eq!(
            classify_swapchain(
                dxgi_formats::R10G10B10A2_UNORM,
                dxgi_colorspaces::RGB_FULL_G2084_NONE_P2020
            ),
            HdrColorMode::Hdr10
        );
        assert_eq!(
            classify_swapchain(
                dxgi_formats::R10G10B10A2_UNORM,
                dxgi_colorspaces::RGB_FULL_G22_NONE_P709
            ),
            HdrColorMode::Sdr8,
            "a 10-bit backbuffer without the PQ color space is SDR"
        );
        assert_eq!(
            classify_swapchain(
                dxgi_formats::R16G16B16A16_FLOAT,
                dxgi_colorspaces::RGB_FULL_G22_NONE_P709
            ),
            HdrColorMode::ScRgb16
        );
        assert_eq!(
            default_colorspace_for_mode(HdrColorMode::Hdr10),
            dxgi_colorspaces::RGB_FULL_G2084_NONE_P2020
        );
        assert!(should_hook_command_queue_type(
            dxgi_classify::d3d12_queue_types::DIRECT
        ));
        assert!(!should_hook_command_queue_type(
            dxgi_classify::d3d12_queue_types::COPY
        ));
        assert!(!should_hook_command_queue_type(
            dxgi_classify::d3d12_queue_types::COMPUTE
        ));
    }

    #[test]
    fn color_spaces_are_kept_per_swapchain() {
        let (sdr, pq) = (
            dxgi_colorspaces::RGB_FULL_G22_NONE_P709,
            dxgi_colorspaces::RGB_FULL_G2084_NONE_P2020,
        );
        let mut spaces = SwapchainColorSpaces::new();
        assert_eq!(spaces.get(1), sdr, "DXGI's default");
        spaces.on_created(1);
        spaces.on_set(1, pq);
        spaces.on_created(2);
        assert_eq!((spaces.get(1), spaces.get(2)), (pq, sdr));
        assert_eq!(
            spaces.get(3),
            pq,
            "an unseen swapchain follows the last call"
        );
        spaces.on_created(1);
        assert_eq!(spaces.get(1), sdr, "a new swapchain at an old address");
        for sc in 10..60 {
            spaces.on_created(sc);
        }
        assert_eq!(spaces.get(59), sdr);
    }

    #[test]
    fn tl_in_hook_prevents_reentrancy_and_resets_on_drop() {
        assert!(!tl_in_hook_active());
        {
            let guard = InHookGuard::try_enter().expect("outer enter succeeds");
            assert!(tl_in_hook_active());
            assert!(
                InHookGuard::try_enter().is_none(),
                "nested enter must be rejected while TL_IN_HOOK is active"
            );
            assert!(
                tl_in_hook_active(),
                "a rejected enter must leave the outer guard in place"
            );
            drop(guard);
        }
        assert!(!tl_in_hook_active());
    }

    #[test]
    fn vfs_table_resolves_normalized_suffixes_and_layers() {
        let tmp = tempdir().unwrap();
        let vfs = VfsOverrideTable::new(Some(tmp.path().join("cache")));
        let vp = VPath::new("data/world/weather.bxml").unwrap();
        let h1 = vfs
            .mount(
                &vp,
                &OverrideSource::FilePath(PathBuf::from("/mods/a/weather.bxml")),
            )
            .unwrap();
        let h2 = vfs
            .mount(
                &vp,
                &OverrideSource::in_memory(Arc::<[u8]>::from(b"override-b".as_slice())),
            )
            .unwrap();

        let hit = vfs
            .resolve_open_path(r"\\?\C:\Games\Fable\Data\World\weather.bxml")
            .unwrap();
        assert!(hit.to_string_lossy().contains("vfs_"));

        vfs.unmount(h2).unwrap();
        let after = vfs
            .resolve_open_path(r"C:/Games/Fable/data/world/weather.bxml")
            .unwrap();
        assert_eq!(after, PathBuf::from("/mods/a/weather.bxml"));
        vfs.unmount(h1).unwrap();
        assert!(vfs.resolve_open_path(r"Data\World\weather.bxml").is_none());
    }

    #[test]
    fn safe_mode_emits_fx_e310_and_disables_ui_panels() {
        let tmp = tempdir().unwrap();
        let cfg = BridgeConfig {
            overlay_enabled: false,
            overlay_safe_mode: true,
            recon_enabled: true,
            vfs_hooks_enabled: false,
            dx12_hooks_enabled: false,
            mods_dir: Some(tmp.path().to_path_buf()),
            ..BridgeConfig::default()
        };
        let bridge = ForzaTechBridge::new(cfg);
        let ui = bridge.query_rpg_domain().unwrap().ui().unwrap();
        assert!(!ui.is_overlay_enabled());

        let err = ui
            .register_panel("test_mod", "Test Panel", Arc::new(|_| {}))
            .unwrap_err();
        assert!(matches!(err, BridgeError::OverlayDisabled { .. }));

        let log = std::fs::read_to_string(tmp.path().join("_runtime/logs/fablex.jsonl")).unwrap();
        assert!(log.contains(FX_E310_CODE));
    }

    #[test]
    fn arcswap_multiplexer_preserves_ascending_priority_and_fifo() {
        let bridge = ForzaTechBridge::new(BridgeConfig {
            vfs_hooks_enabled: false,
            dx12_hooks_enabled: false,
            ..BridgeConfig::default()
        });
        let trace = Arc::new(Mutex::new(Vec::new()));
        let t1 = Arc::clone(&trace);
        let t2 = Arc::clone(&trace);
        let t3 = Arc::clone(&trace);

        bridge
            .register_callback(
                HookPoint::Tick,
                10,
                Arc::new(move |_| {
                    t1.lock().unwrap().push("p10");
                    HookControl::Continue
                }),
            )
            .unwrap();
        bridge
            .register_callback(
                HookPoint::Tick,
                -5,
                Arc::new(move |_| {
                    t2.lock().unwrap().push("p-5");
                    HookControl::Continue
                }),
            )
            .unwrap();
        bridge
            .register_callback(
                HookPoint::Tick,
                10,
                Arc::new(move |_| {
                    t3.lock().unwrap().push("p10_fifo");
                    HookControl::Continue
                }),
            )
            .unwrap();

        let mut ctx = HookContext::tick(1.0 / 60.0);
        bridge.dispatch_hook(HookPoint::Tick, &mut ctx);
        assert_eq!(*trace.lock().unwrap(), vec!["p-5", "p10", "p10_fifo"]);
    }

    #[test]
    fn recon_mode_logs_streamline_and_dxgi_transitions() {
        let tmp = tempdir().unwrap();
        let recon = ReconLogger::new(true, Some(tmp.path()));
        recon.record_module("sl.interposer.dll");
        recon.record_dxgi("ResizeBuffers format=10 scRGB");
        recon.record_signature("hit 0x140001000");

        let report = recon.snapshot_report();
        assert!(report.streamline_detected);
        assert_eq!(report.dxgi_events.len(), 1);
        let raw = std::fs::read_to_string(tmp.path().join("_runtime/logs/recon.log")).unwrap();
        assert!(raw.contains("sl.interposer.dll"));
        assert!(raw.contains("ResizeBuffers"));

        let sig_pat = BytePattern::parse("48 89 5C 24 ?").unwrap();
        let bridge = ForzaTechBridge::new(BridgeConfig {
            vfs_hooks_enabled: false,
            dx12_hooks_enabled: false,
            ..BridgeConfig::default()
        });
        bridge.register_signature(sig_pat.clone(), 0x1234);
        assert_eq!(bridge.resolve_signature(&sig_pat).unwrap(), 0x1234);
    }

    #[test]
    fn bridge_shutdown_writes_recon_report_json_and_flushes_logs() {
        let tmp = tempdir().unwrap();
        let cfg = BridgeConfig {
            overlay_enabled: true,
            recon_enabled: true,
            vfs_hooks_enabled: false,
            dx12_hooks_enabled: false,
            mods_dir: Some(tmp.path().to_path_buf()),
            ..BridgeConfig::default()
        };
        let bridge = ForzaTechBridge::new(cfg);
        bridge.recon().record_host_executable("Fable.exe");
        bridge.recon().record_pe_imports(vec![
            PeImportEntry {
                dll: "version.dll".to_string(),
                functions: vec!["GetFileVersionInfoSizeW".to_string()],
            },
            PeImportEntry {
                dll: "dstorage.dll".to_string(),
                functions: vec!["DStorageGetFactory".to_string()],
            },
            PeImportEntry {
                dll: "sl.interposer.dll".to_string(),
                functions: vec!["slInit".to_string()],
            },
        ]);
        bridge
            .recon()
            .record_vfs(r"CreateFileW open C:\Games\Fable\Media\data.bxml");
        bridge
            .recon()
            .record_directstorage(r"IDStorageFactory::OpenFile C:\Games\Fable\Media\data.slt");
        bridge.shutdown();

        let report_path = tmp.path().join("_runtime/logs/recon_report.json");
        assert!(report_path.is_file(), "missing {}", report_path.display());
        let report: ReconReport =
            serde_json::from_str(&std::fs::read_to_string(&report_path).unwrap()).unwrap();
        assert_eq!(report.schema_version, 1);
        assert_eq!(report.host_executable.as_deref(), Some("Fable.exe"));
        assert!(report.directstorage_detected);
        assert!(report.streamline_detected);
        assert_eq!(report.triage.recommended_proxy, "version.dll");
        assert_eq!(
            report.triage.recommended_vfs_strategy,
            "internal_forzatech_mount"
        );
        assert!(!report.triage.overlay_warnings.is_empty());

        let log_raw = std::fs::read_to_string(tmp.path().join("_runtime/logs/recon.log")).unwrap();
        assert!(log_raw.contains("CreateFileW open"));
        assert!(log_raw.contains("IDStorageFactory::OpenFile"));
    }
}
