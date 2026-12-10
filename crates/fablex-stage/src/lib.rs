//! FableExt runtime orchestrator (`fablex_core.dll`), MSVC C SEH attribution shim,
//! USVFS-safe `PollWatcher` hot-reloader, and out-of-process crashwatch bundle packer.

pub mod addressing;
pub mod crash_protocol;
pub mod hot_reload;
pub mod native_loader;
pub mod runtime;

pub use crash_protocol::{
    pack_crash_report_zip, CrashAttribution, CrashBundleData, CrashSharedMemory, CRASH_SHM_MAGIC,
    RING_BUFFER_CAPACITY,
};
pub use hot_reload::{HotReloader, WatchedModRoot};
pub use native_loader::{NativeHostContext, NativePluginManager};
pub use runtime::{
    active_script_host, bootstrap_runtime_with_dir, fablex_bootstrap,
    fablex_bootstrap_with_mods_dir, fablex_is_bootstrapped, fablex_shutdown, fablex_tick,
    poll_hot_reloads_now, resolve_mods_dir, shutdown_runtime, tick_runtime, FablexUserFlags,
    StageRuntime,
};

/// Crate identifier constant.
pub const CRATE_NAME: &str = "fablex-stage";

/// Workspace dependencies exposed by `fablex-stage`.
pub const WORKSPACE_DEPS: &[&str] = &[
    "fablex-abi",
    "fablex-sdk",
    "fablex-bridge-api",
    "fablex-scene",
    "fablex-script",
    "forzatech-bridge",
];

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Read;

    use fablex_scene::{LoadOrderEntry, LoadOrderFile, LoadOrderGenerator};
    use tempfile::tempdir;
    use zip::ZipArchive;

    use super::*;

    #[test]
    fn ring_buffer_caps_at_250_chronological_entries() {
        let mut shm = CrashSharedMemory::new_boxed();
        for i in 0..310 {
            let line = serde_json::json!({ "seq": i, "msg": format!("entry-{i}") }).to_string();
            shm.push_log_line(&line);
        }

        let logs = shm.read_recent_logs();
        assert_eq!(logs.len(), RING_BUFFER_CAPACITY);
        assert_eq!(RING_BUFFER_CAPACITY, 250);
        let first: serde_json::Value = serde_json::from_str(&logs[0]).unwrap();
        let last: serde_json::Value = serde_json::from_str(&logs[249]).unwrap();
        assert_eq!(first["seq"], 60);
        assert_eq!(last["seq"], 309);
    }

    #[test]
    fn crash_bundle_zip_contains_all_7_required_artifacts() {
        let tmp = tempdir().unwrap();
        let mut shm = CrashSharedMemory::new_boxed();
        shm.set_snapshots(
            r#"["ci_faulty_native"]"#,
            r#"[{"mod_id":"ci_faulty_native","version":"0.1.0"}]"#,
            r#"{"character":true,"ui":true}"#,
            r#"{"abi_major":1,"abi_minor":0}"#,
        );
        shm.record_attribution(
            "ci_faulty_native",
            "on_tick",
            "FX-E405",
            0xC000_0005,
            0x0000_7FF7_1234_5678,
            4242,
            0x1000,
        );

        let bundle = shm.to_bundle_data();
        let synthetic_dmp = b"MDMP\x93\xA7\x00\x00synthetic-minidump";
        let zip_path = pack_crash_report_zip(tmp.path(), synthetic_dmp, &bundle).unwrap();
        assert!(zip_path.is_file());

        let file = fs::File::open(&zip_path).unwrap();
        let mut archive = ZipArchive::new(file).unwrap();
        let names: Vec<String> = archive
            .file_names()
            .map(|r| r.unwrap().into_owned())
            .collect();
        for required in [
            "crash.dmp",
            "attribution.json",
            "load_order.json",
            "mod_graph.json",
            "domains.json",
            "environment.json",
            "recent_logs.jsonl",
        ] {
            assert!(names.contains(&required.to_string()), "missing {required}");
        }

        let mut dmp_read = Vec::new();
        archive
            .by_name("crash.dmp")
            .unwrap()
            .read_to_end(&mut dmp_read)
            .unwrap();
        assert!(dmp_read.starts_with(b"MDMP"));

        let mut attr_str = String::new();
        archive
            .by_name("attribution.json")
            .unwrap()
            .read_to_string(&mut attr_str)
            .unwrap();
        assert!(attr_str.contains("ci_faulty_native"));
        assert!(attr_str.contains("FX-E405"));
    }

    #[test]
    fn hot_reloader_prefers_real_path_from_load_order() {
        let tmp = tempdir().unwrap();
        let staged_dir = tmp.path().join("mods");
        let real_mod_dir = tmp.path().join("mo2_real_mod");
        fs::create_dir_all(staged_dir.join("alpha/scripts")).unwrap();
        fs::create_dir_all(real_mod_dir.join("scripts")).unwrap();

        let lo = LoadOrderFile {
            schema_version: 1,
            generated_by: LoadOrderGenerator::Mo2,
            generated_at: "2026-12-09T00:00:00Z".to_string(),
            profile: Some("Default".to_string()),
            game_root: None,
            mods: vec![LoadOrderEntry {
                mod_id: "alpha".to_string(),
                enabled: true,
                priority: 0,
                staging_dir: None,
                real_path: Some(real_mod_dir.to_string_lossy().into_owned()),
                source_mod_name: Some("Alpha Real".to_string()),
            }],
        };

        let roots = HotReloader::resolve_watch_roots(
            &staged_dir,
            Some(&lo),
            &[("alpha".to_string(), staged_dir.join("alpha"))],
        );
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0].watch_root, real_mod_dir);
    }

    static RUNTIME_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn stage_bootstrap_hot_reload_and_safe_mode_end_to_end() {
        let _runtime_guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let handle = std::thread::Builder::new()
            .name("stage_bootstrap_e2e".to_string())
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let tmp = tempdir().unwrap();
                let mods_dir = tmp.path().join("FableExtMods");
                let mod_a = mods_dir.join("mod_alpha");
                let mod_bad = mods_dir.join("mod_broken");
                fs::create_dir_all(mod_a.join("scripts")).unwrap();
                fs::create_dir_all(mod_bad.join("scripts")).unwrap();
                fs::create_dir_all(mods_dir.join("_config")).unwrap();

                fs::write(
                    mod_a.join("manifest.json"),
                    serde_json::json!({
                        "schema_version": 1,
                        "mod_id": "mod_alpha",
                        "name": "Alpha",
                        "version": "1.0.0",
                        "author": "Test",
                        "abi_version": "1.0",
                        "tiers": { "scripts": ["scripts/main.lua"] }
                    })
                    .to_string(),
                )
                .unwrap();
                fs::write(
                    mod_a.join("scripts/main.lua"),
                    "REV = 1\nfablex.log.info('rev 1 booted')\n",
                )
                .unwrap();

                fs::write(
                    mod_bad.join("manifest.json"),
                    serde_json::json!({
                        "schema_version": 1,
                        "mod_id": "mod_broken",
                        "name": "Broken",
                        "version": "1.0.0",
                        "author": "Test",
                        "abi_version": "1.0",
                        "tiers": { "scripts": ["scripts/bad.lua"] }
                    })
                    .to_string(),
                )
                .unwrap();
                fs::write(
                    mod_bad.join("scripts/bad.lua"),
                    "error('intentional lua fault')",
                )
                .unwrap();

                // Trigger safe-mode via `_config/fablex.toml` (`overlay_enabled = false`)
                fs::write(
                    mods_dir.join("_config/fablex.toml"),
                    "[ui]\noverlay_enabled = false\n[fablex]\nrecon = true\n",
                )
                .unwrap();

                let _ = shutdown_runtime();
                bootstrap_runtime_with_dir(Some(&mods_dir)).unwrap();
                assert_eq!(fablex_is_bootstrapped(), 1);

                let host = active_script_host().unwrap();
                assert!(host.is_quarantined("mod_broken"));
                assert!(!host.is_quarantined("mod_alpha"));
                assert_eq!(
                    host.eval_json_in_mod("mod_alpha", "rev_check_1", "return REV")
                        .unwrap(),
                    serde_json::json!(1)
                );

                // Update mod_alpha script on disk and verify USVFS-safe PollWatcher reloads atomically!
                fs::write(
                    mod_a.join("scripts/main.lua"),
                    "REV = 2\nfablex.log.info('rev 2 reloaded')\n",
                )
                .unwrap();
                let reloaded = poll_hot_reloads_now();
                assert!(
                    reloaded.iter().any(|(id, ok)| id == "mod_alpha" && *ok),
                    "expected mod_alpha reload in {reloaded:?}"
                );
                assert_eq!(
                    host.eval_json_in_mod("mod_alpha", "rev_check_2", "return REV")
                        .unwrap(),
                    serde_json::json!(2)
                );

                let log_raw =
                    fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
                assert!(log_raw.contains("FX-E310"));

                shutdown_runtime();
                assert_eq!(fablex_is_bootstrapped(), 0);
            })
            .expect("spawn test thread");
        handle.join().expect("stage bootstrap test thread panicked");
    }

    #[test]
    fn stage_bootstrap_and_shutdown_write_recon_report_json() {
        let _runtime_guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let handle = std::thread::Builder::new()
            .name("stage_recon_report".to_string())
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let tmp = tempdir().unwrap();
                let mods_dir = tmp.path().join("FableExtMods");
                fs::create_dir_all(mods_dir.join("_config")).unwrap();
                fs::write(
                    mods_dir.join("_config/fablex.toml"),
                    "[fablex]\nrecon = true\n",
                )
                .unwrap();

                let _ = shutdown_runtime();
                bootstrap_runtime_with_dir(Some(&mods_dir)).unwrap();

                let report_path = mods_dir.join("_runtime/logs/recon_report.json");
                assert!(
                    report_path.is_file(),
                    "expected {} right after bootstrap",
                    report_path.display()
                );
                let after_boot: forzatech_bridge::ReconReport =
                    serde_json::from_str(&fs::read_to_string(&report_path).unwrap()).unwrap();
                assert_eq!(after_boot.schema_version, 1);
                assert!(after_boot.recon_enabled);
                assert_eq!(after_boot.triage.recommended_proxy, "version.dll");
                assert!(!after_boot.triage.recommended_vfs_strategy.is_empty());

                shutdown_runtime();
                assert!(report_path.is_file());
                let after_shutdown: forzatech_bridge::ReconReport =
                    serde_json::from_str(&fs::read_to_string(&report_path).unwrap()).unwrap();
                assert_eq!(after_shutdown.schema_version, 1);
                assert!(after_shutdown.recon_enabled);
            })
            .expect("spawn recon report test thread");
        handle.join().expect("stage recon test thread panicked");
    }

    #[test]
    fn mod_disabled_for_missing_ids_mounts_no_files() {
        let _runtime_guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let handle = std::thread::Builder::new()
            .name("stage_required_ids".to_string())
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let tmp = tempdir().unwrap();
                let mods_dir = tmp.path().join("FableExtMods");
                let write_mod = |id: &str, requires_ids: &[&str]| {
                    let dir = mods_dir.join(id);
                    fs::create_dir_all(dir.join("assets/data")).unwrap();
                    fs::write(dir.join(format!("assets/data/{id}.txt")), id).unwrap();
                    fs::write(
                        dir.join("manifest.json"),
                        serde_json::json!({
                            "schema_version": 1,
                            "mod_id": id,
                            "name": id,
                            "version": "1.0.0",
                            "author": "Test",
                            "abi_version": "1.0",
                            "requires_ids": requires_ids,
                        })
                        .to_string(),
                    )
                    .unwrap();
                };
                write_mod("mod_keep", &[]);
                // No game image off Windows, so every ID is unresolved.
                write_mod("mod_needs_ids", &["player.apply_damage"]);

                let _ = shutdown_runtime();
                bootstrap_runtime_with_dir(Some(&mods_dir)).unwrap();

                let log_raw =
                    fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
                assert!(log_raw.contains("FX-E304") && log_raw.contains("mod_needs_ids"));
                let index: serde_json::Value = serde_json::from_str(
                    &fs::read_to_string(mods_dir.join("_runtime/cache/cache_index.json")).unwrap(),
                )
                .unwrap();
                assert_eq!(
                    index["vfs_layers"], 1,
                    "only mod_keep's override may be mounted: {index}"
                );
                shutdown_runtime();
            })
            .expect("spawn required ids test thread");
        handle
            .join()
            .expect("stage required ids test thread panicked");
    }
}
