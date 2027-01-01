//! FableExt runtime orchestrator (`fablex_core.dll`), MSVC C SEH attribution shim,
//! USVFS-safe `PollWatcher` hot-reloader, and out-of-process crashwatch bundle packer.

pub mod addressing;
pub mod asset_breaker;
pub mod bench;
pub mod boot;
pub mod boot_state;
pub mod cache_prune;
pub mod causal;
pub mod console_window;
pub mod content_cache;
pub mod core_runtime;
pub mod crash_protocol;
pub mod crashwatch_session;
pub mod explorer_window;
pub mod flight_recorder;
pub mod frame_cost;
pub mod game_db;
pub mod hook_threads_selftest;
pub mod hot_reload;
pub mod inprocess_crash;
pub mod integrity_canary;
pub mod isolation;
pub mod lifecycle;
pub mod live_link;
pub mod memory;
#[cfg(feature = "mockgame")]
pub mod mockgame;
mod native_input;
pub mod native_interop;
pub mod native_leases;
pub mod native_loader;
pub mod native_morphs;
pub mod native_pipelines;
pub mod notices;
pub mod originals;
mod player_message;
pub mod plugin_crashes;
pub mod runtime;
pub mod runtime_log;
pub mod safety_gate;
pub mod selftest;
pub mod settings_menu;
pub mod sledgehammer_boot;
pub mod timing;
mod value_feeds;

pub use boot::{exe_allowed, BootConfig};
pub use core_runtime::{
    CoreRuntime, RuntimeSelection, SledgehammerPart, SLEDGEHAMMER_REV, SLEDGEHAMMER_WIRED,
};
pub use crash_protocol::{
    pack_crash_report_zip, CrashAttribution, CrashBundleData, CrashSharedMemory, CRASH_SHM_MAGIC,
    RING_BUFFER_CAPACITY,
};
pub use hot_reload::{HotReloader, WatchedModRoot};
pub use isolation::{check_with_isolation, dependents_closure, DisabledMod, IsolatedScene};
pub use native_loader::{NativeHostContext, NativePluginManager};
pub use notices::{CoreNotice, NoticeQueue, NoticeSeverity};
pub use runtime::{
    active_script_host, boot_stage, boot_stage0, boot_stage1, bootstrap_runtime_with_dir,
    disabled_mods, fablex_boot_stage, fablex_bootstrap, fablex_bootstrap_with_mods_dir,
    fablex_frames_ticked, fablex_is_bootstrapped, fablex_notify_game_loaded,
    fablex_notify_game_saved, fablex_notify_game_saving, fablex_notify_world_ready,
    fablex_shutdown, fablex_tick, frames_ticked, notice_history, notify_game_loaded,
    notify_game_saved, notify_game_saving, notify_world_ready, poll_hot_reloads_now,
    reconcile_pending_cosaves, resolve_mods_dir, shutdown_runtime, tick_runtime, BootStage,
    FablexUserFlags, StageRuntime, TOPIC_GAME_LOADED, TOPIC_GAME_SAVING,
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
    "fablex-bxml",
];

#[cfg(test)]
pub(crate) static RUNTIME_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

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
        let shm = CrashSharedMemory::new_boxed();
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
        let shm = CrashSharedMemory::new_boxed();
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
            "SUMMARY.txt",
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

        let mut summary_str = String::new();
        archive
            .by_name("SUMMARY.txt")
            .unwrap()
            .read_to_string(&mut summary_str)
            .unwrap();
        assert!(summary_str.contains("ci_faulty_native"), "{summary_str}");
        assert!(summary_str.contains("FX-E405"), "{summary_str}");
        assert!(summary_str.contains("0xC0000005"), "{summary_str}");
        assert!(summary_str.contains("crash.dmp"), "{summary_str}");
        assert!(
            summary_str.contains("fablex doctor --bundle"),
            "{summary_str}"
        );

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
            schema_uri: None,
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
                        "abi_version": "0.3",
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
                        "abi_version": "0.3",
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
                    "[ui]\noverlay_enabled = false\n[fablex]\nrecon = true\n[dev]\nhot_reload = true\n",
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

    /// `#393`: the file a first start creates must not count as the player's own choice.
    #[test]
    fn first_start_turns_the_overlay_on() {
        let _runtime_guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let handle = std::thread::Builder::new()
            .name("stage_first_start".to_string())
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let tmp = tempdir().unwrap();
                let mods_dir = tmp.path().join("FableExtMods");
                fs::create_dir_all(&mods_dir).unwrap();

                // The second start reads the file that the first one wrote.
                for _ in 0..2 {
                    let _ = shutdown_runtime();
                    bootstrap_runtime_with_dir(Some(&mods_dir)).unwrap();
                    assert!(mods_dir.join("_config/fablex.toml").is_file());
                    let log =
                        fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
                    assert!(!log.contains("FX-E310"), "{log}");
                    assert!(log.contains("FX-I050"), "no console window: {log}");
                    shutdown_runtime();
                }
            })
            .expect("spawn first start test thread");
        handle.join().expect("first start test thread panicked");
    }

    #[test]
    fn only_the_player_or_safe_mode_turns_the_overlay_off() {
        for (config, on) in [
            ("", true),
            ("[ui]\nui_scale = 1.0\n", true),
            ("[ui]\noverlay_enabled = true\n", true),
            ("[ui]\noverlay_enabled = false\n", false),
            ("[ui]\noverlay_enabled = \"false\"\n", false),
        ] {
            let tmp = tempdir().unwrap();
            fs::create_dir_all(tmp.path().join("_config")).unwrap();
            fs::write(tmp.path().join("_config/fablex.toml"), config).unwrap();
            let flags = FablexUserFlags::load(tmp.path());
            assert_eq!(flags.overlay_enabled, on, "{config}");
            assert_eq!(flags.overlay_safe_mode, !on, "{config}");
        }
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

    fn write_manifest(dir: &std::path::Path, id: &str, extra: serde_json::Value) {
        fs::create_dir_all(dir).unwrap();
        let mut m = serde_json::json!({
            "schema_version": 1,
            "mod_id": id,
            "name": id,
            "version": "1.0.0",
            "author": "Test",
            "abi_version": format!("{}.{}", fablex_abi::FABLEX_ABI_MAJOR, fablex_abi::FABLEX_ABI_MINOR),
        });
        for (k, v) in extra.as_object().unwrap() {
            m[k] = v.clone();
        }
        fs::write(dir.join("manifest.json"), m.to_string()).unwrap();
    }

    #[test]
    fn one_failing_mod_does_not_abort_boot() {
        let _runtime_guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let handle = std::thread::Builder::new()
            .name("stage_isolation".to_string())
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let tmp = tempdir().unwrap();
                let mods_dir = tmp.path().join("FableExtMods");
                fs::create_dir_all(mods_dir.join("_config")).unwrap();
                fs::write(
                    mods_dir.join("_config/fablex.toml"),
                    "[dev]\ngame_build_override = \"1.0.0\"\n",
                )
                .unwrap();

                let healthy = mods_dir.join("healthy");
                write_manifest(
                    &healthy,
                    "healthy",
                    serde_json::json!({ "tiers": { "scripts": ["scripts/main.lua"] } }),
                );
                fs::create_dir_all(healthy.join("scripts")).unwrap();
                fs::write(healthy.join("scripts/main.lua"), "OK = true\n").unwrap();

                write_manifest(
                    &mods_dir.join("future_only"),
                    "future_only",
                    serde_json::json!({ "game_build_range": ">=9.0.0" }),
                );

                let native = mods_dir.join("bad_native");
                write_manifest(
                    &native,
                    "bad_native",
                    serde_json::json!({
                        "tiers": { "assets": true, "plugins": ["plugins/bad_native.dll"] }
                    }),
                );
                fs::create_dir_all(native.join("plugins")).unwrap();
                fs::write(native.join("plugins/bad_native.dll"), b"not a library").unwrap();
                fs::create_dir_all(native.join("assets/ui")).unwrap();
                fs::write(native.join("assets/ui/bad_native.dds"), b"DDS ").unwrap();

                let needs_native = mods_dir.join("needs_native");
                write_manifest(
                    &needs_native,
                    "needs_native",
                    serde_json::json!({
                        "dependencies": { "bad_native": ">=1.0.0" },
                        "tiers": { "scripts": ["scripts/main.lua"] }
                    }),
                );
                fs::create_dir_all(needs_native.join("scripts")).unwrap();
                fs::write(needs_native.join("scripts/main.lua"), "DEP = true\n").unwrap();

                let _ = shutdown_runtime();
                bootstrap_runtime_with_dir(Some(&mods_dir)).unwrap();
                assert_eq!(fablex_is_bootstrapped(), 1);

                let host = active_script_host().unwrap();
                assert_eq!(
                    host.eval_json_in_mod("healthy", "ok", "return OK").unwrap(),
                    serde_json::json!(true)
                );
                assert!(
                    host.mod_status("needs_native").is_none(),
                    "dependent of a failed native plugin must be unloaded"
                );

                let log = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
                let disabled: Vec<serde_json::Value> = log
                    .lines()
                    .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
                    .filter(|v| v["disabled"] == serde_json::json!(true))
                    .collect();
                let ids: Vec<&str> = disabled
                    .iter()
                    .map(|v| v["mod_id"].as_str().unwrap())
                    .collect();
                assert!(ids.contains(&"future_only"), "{log}");
                assert!(ids.contains(&"bad_native"), "{log}");
                assert!(ids.contains(&"needs_native"), "{log}");
                assert!(!ids.contains(&"healthy"));

                // Stage 0 mounted bad_native's asset; Stage 1 must remount without it.
                assert!(log.contains("FX-I005"), "{log}");
                let index: serde_json::Value = serde_json::from_str(
                    &fs::read_to_string(mods_dir.join("_runtime/cache/cache_index.json")).unwrap(),
                )
                .unwrap();
                assert_eq!(index["vfs_layers"], serde_json::json!(0), "{index}");

                shutdown_runtime();
            })
            .expect("spawn isolation test thread");
        handle.join().expect("isolation test thread panicked");
    }

    #[test]
    fn stage0_serves_later_patch_over_earlier_bxml_asset() {
        check_stage0_bxml("fablex");
    }

    #[test]
    fn sledgehammer_stage0_serves_later_patch_over_earlier_bxml_asset() {
        check_stage0_bxml("sledgehammer");
    }

    /// `#388`: patches whose original is the game's own file.
    struct GameTables {
        _tmp: tempfile::TempDir,
        game: std::path::PathBuf,
        mods: std::path::PathBuf,
    }

    impl GameTables {
        const PRICES: &'static str = "Media/Data/Prices.bxml";

        fn new(runtime_name: &str) -> Self {
            let tmp = tempdir().unwrap();
            let game = tmp.path().join("Game");
            let mods = game.join("FableExtMods");
            fs::create_dir_all(mods.join("_config")).unwrap();
            fs::write(
                mods.join("_config/fablex.toml"),
                format!(
                    "[core]\nruntime = \"{runtime_name}\"\n[boot]\nstage1_fallback_seconds = 0\n"
                ),
            )
            .unwrap();
            Self {
                _tmp: tmp,
                game,
                mods,
            }
        }

        fn table(attr: &str, value: i32) -> Vec<u8> {
            use fablex_scene::{DataDocument, DataNode, TypedValue};
            let mut root = DataNode::new("Prices");
            root.attributes.insert(attr.into(), TypedValue::I32(value));
            fablex_bxml::data_to_bxml_document(&DataDocument::new(root))
                .unwrap()
                .to_bytes()
                .unwrap()
        }

        fn put(&self, file: &str, bytes: &[u8]) {
            let path = self.game.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }

        /// A mod with one patch file per `(file name, target, operation)`.
        fn patch_mod(&self, id: &str, patches: &[(&str, &str, serde_json::Value)]) {
            let dir = self.mods.join(id);
            write_manifest(&dir, id, serde_json::json!({}));
            fs::create_dir_all(dir.join("patches")).unwrap();
            for (file, target, operation) in patches {
                let patch = serde_json::json!({
                    "schema_version": 1, "target": target, "operations": [operation]
                });
                fs::write(dir.join("patches").join(file), patch.to_string()).unwrap();
            }
        }

        fn halve(attr: &str) -> serde_json::Value {
            serde_json::json!({
                "op": "multiply", "path": format!("Prices/@{attr}"),
                "value": 0.5, "value_type": "i32"
            })
        }

        /// Starts FableExt and returns the `cost` in the file the game gets, if redirected.
        fn start(&self) -> impl Fn(&str) -> Option<i32> + '_ {
            let _ = shutdown_runtime();
            boot_stage0(Some(&self.mods)).unwrap();
            |file| {
                let guard = runtime::lock_runtime();
                let vfs = guard.as_ref().unwrap().bridge.vfs();
                let path = self.game.join(file);
                vfs.resolve_open_path(&path.to_string_lossy()).map(|p| {
                    let served = fablex_formats::BxmlDocument::from_bytes(&fs::read(p).unwrap());
                    let table = fablex_bxml::bxml_to_data_document(&served.unwrap()).unwrap();
                    match table.root.attributes["cost"] {
                        fablex_scene::TypedValue::I32(cost) => cost,
                        ref other => panic!("{other:?}"),
                    }
                })
            }
        }

        fn log(&self, code: &str) -> Vec<String> {
            fs::read_to_string(self.mods.join("_runtime/logs/fablex.jsonl"))
                .unwrap()
                .lines()
                .filter(|l| l.contains(&format!("\"{code}\"")))
                .map(str::to_owned)
                .collect()
        }

        fn disabled() -> Vec<String> {
            let guard = runtime::lock_runtime();
            let disabled = &guard.as_ref().unwrap().disabled_mods;
            disabled.iter().cloned().collect()
        }
    }

    #[test]
    fn a_patch_changes_the_games_own_loose_file() {
        for runtime_name in ["fablex", "sledgehammer"] {
            run_isolated(&format!("stage_game_file_{runtime_name}"), move || {
                let t = GameTables::new(runtime_name);
                let original = GameTables::table("cost", 100);
                t.put(GameTables::PRICES, &original);
                t.patch_mod(
                    "half_price",
                    &[(
                        "a.patch.json",
                        GameTables::PRICES,
                        GameTables::halve("cost"),
                    )],
                );

                let served = t.start();
                assert_eq!(served(GameTables::PRICES), Some(50));
                // On Windows this test's own reads are redirected too, like the game's.
                let on_disk = forzatech_bridge::game_folder::without_redirects(|| {
                    fs::read(t.game.join(GameTables::PRICES)).unwrap()
                });
                assert_eq!(on_disk, original);

                // A game update changes the table: the next start uses the new one, and the
                // start after that removes the file nobody uses any more.
                t.put(GameTables::PRICES, &GameTables::table("cost", 300));
                assert_eq!(t.start()(GameTables::PRICES), Some(150));
                let _ = t.start();
                shutdown_runtime();
                let shards = fs::read_dir(t.mods.join("_runtime/cache/objects")).unwrap();
                let objects = shards
                    .flat_map(|shard| fs::read_dir(shard.unwrap().path()).unwrap())
                    .count();
                assert_eq!(objects, 1);
                assert!(t.log("FX-W217").is_empty() && t.log("FX-W218").is_empty());
            });
        }
    }

    #[test]
    fn a_patch_changes_a_table_in_one_of_the_games_archives() {
        use std::io::Write;
        run_isolated("stage_game_archive", || {
            let t = GameTables::new("sledgehammer");
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            zip.start_file(GameTables::PRICES, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(&GameTables::table("cost", 100)).unwrap();
            t.put(
                "Media/Packages/Data.zip",
                &zip.finish().unwrap().into_inner(),
            );
            t.patch_mod(
                "half_price",
                &[(
                    "a.patch.json",
                    GameTables::PRICES,
                    GameTables::halve("cost"),
                )],
            );
            for _ in 0..2 {
                assert_eq!(t.start()(GameTables::PRICES), Some(50));
            }
            shutdown_runtime();
        });
    }

    #[test]
    fn a_patch_without_an_original_or_that_does_not_fit_is_named_and_skipped() {
        run_isolated("stage_patch_misfit", || {
            let t = GameTables::new("sledgehammer");
            t.put(GameTables::PRICES, &GameTables::table("cost", 100));
            t.put("Media/Data/Game.slt", b"SQLite format 3\0");
            t.patch_mod(
                "tweaks",
                &[
                    (
                        "good.patch.json",
                        GameTables::PRICES,
                        GameTables::halve("cost"),
                    ),
                    (
                        "moved.patch.json",
                        GameTables::PRICES,
                        GameTables::halve("tax"),
                    ),
                    (
                        "gone.patch.json",
                        "Media/Data/Gone.bxml",
                        GameTables::halve("cost"),
                    ),
                    (
                        "table.patch.json",
                        "Media/Data/Game.slt",
                        GameTables::halve("cost"),
                    ),
                ],
            );
            let served = t.start();
            // The rest of the mod keeps working.
            assert_eq!(served(GameTables::PRICES), Some(50));
            assert!(GameTables::disabled().is_empty());
            shutdown_runtime();

            let without = t.log("FX-W217");
            assert_eq!(without.len(), 2, "{without:?}");
            assert!(without.iter().any(|l| l.contains("gone.patch.json")
                && l.contains("tweaks")
                && l.contains("Media/Data/Gone.bxml")));
            assert!(without.iter().any(|l| l.contains("table.patch.json")
                && l.contains("only change .bxml, .xml and .str")));
            let misfit = t.log("FX-W218");
            assert_eq!(misfit.len(), 1, "{misfit:?}");
            assert!(misfit[0].contains("moved.patch.json") && misfit[0].contains("FX-E214"));
        });
    }

    #[test]
    fn a_patch_falls_back_to_the_games_file_when_the_mod_that_replaced_it_is_disabled() {
        run_isolated("stage_original_after_remount", || {
            let t = GameTables::new("fablex");
            t.put(GameTables::PRICES, &GameTables::table("cost", 100));
            // Stage 1 disables this mod, because its plugin does not load.
            let replacer = t.mods.join("a_replacer");
            write_manifest(
                &replacer,
                "a_replacer",
                serde_json::json!({"tiers": {"assets": true, "plugins": ["plugins/bad.dll"]}}),
            );
            fs::create_dir_all(replacer.join("plugins")).unwrap();
            fs::write(replacer.join("plugins/bad.dll"), b"not a library").unwrap();
            fs::create_dir_all(replacer.join("assets/Media/Data")).unwrap();
            fs::write(
                replacer.join("assets").join(GameTables::PRICES),
                GameTables::table("cost", 10),
            )
            .unwrap();
            t.patch_mod(
                "half_price",
                &[(
                    "a.patch.json",
                    GameTables::PRICES,
                    GameTables::halve("cost"),
                )],
            );

            let served = t.start();
            assert_eq!(served(GameTables::PRICES), Some(5));
            boot_stage1().unwrap();
            assert_eq!(GameTables::disabled(), ["a_replacer"]);
            assert_eq!(served(GameTables::PRICES), Some(50));
            shutdown_runtime();
        });
    }

    fn check_stage0_bxml(runtime_name: &'static str) {
        use fablex_bridge_api::VPath;
        use fablex_scene::{check_mods_dir, DataDocument, DataNode, SceneCheckOptions, TypedValue};

        run_isolated(&format!("stage_bxml_{runtime_name}"), move || {
            const TARGET: &str = "Media/Data/Prices.bxml";
            let tmp = tempdir().unwrap();
            let mods = tmp.path().join("FableExtMods");
            fs::create_dir_all(mods.join("_config")).unwrap();
            fs::write(
                mods.join("_config/fablex.toml"),
                format!(
                    "[core]\nruntime = \"{runtime_name}\"\n[boot]\nstage1_fallback_seconds = 0\n"
                ),
            )
            .unwrap();
            let base = mods.join("base_prices");
            write_manifest(
                &base,
                "base_prices",
                serde_json::json!({"tiers": {"assets": true}}),
            );
            let mut root = DataNode::new("Prices");
            root.attributes.insert("cost".into(), TypedValue::I32(10));
            let mut authored =
                fablex_bxml::data_to_bxml_document(&DataDocument::new(root)).unwrap();
            authored.root_flag = 7;
            authored.string_order = vec!["cost".into(), "Prices".into(), "10".into()];
            let raw = authored.to_bytes().unwrap();
            fs::create_dir_all(base.join("assets/Media/Data")).unwrap();
            let original = base.join("assets").join(TARGET);
            fs::write(&original, &raw).unwrap();

            let patch = mods.join("adjust_prices");
            write_manifest(
                &patch,
                "adjust_prices",
                serde_json::json!({
                    "dependencies": {"base_prices": ">=1.0.0"},
                    "tiers": {
                        "patches": ["patches/prices.patch.json"],
                        "plugins": ["plugins/invalid.dll"]
                    }
                }),
            );
            // Stage 0 can compose the patch. Only Stage 1 tries to load this plugin.
            fs::create_dir_all(patch.join("plugins")).unwrap();
            fs::write(patch.join("plugins/invalid.dll"), b"not a library").unwrap();
            fs::create_dir_all(patch.join("patches")).unwrap();
            fs::write(
                patch.join("patches/prices.patch.json"),
                serde_json::json!({
                    "schema_version": 1,
                    "target": TARGET,
                    "operations": [{
                        "op": "add", "path": "Prices/@cost", "value": 5, "value_type": "i32"
                    }]
                })
                .to_string(),
            )
            .unwrap();

            // Control: the same two mods compose when check receives the authored base.
            let target = VPath::new(TARGET).unwrap();
            let mut opts = SceneCheckOptions::default();
            opts.base_documents.insert(
                target.clone(),
                fablex_bxml::bxml_to_data_document(&authored).unwrap(),
            );
            let checked = check_mods_dir(&mods, &opts);
            assert_eq!(checked.report.load_order, ["base_prices", "adjust_prices"]);
            let patched = &checked.patched_documents[&target];
            assert_eq!(patched.root.attributes["cost"], TypedValue::I32(15));
            let expected = fablex_bxml::data_to_bxml_document_with_base(patched, Some(&authored))
                .unwrap()
                .to_bytes()
                .unwrap();
            assert_ne!(expected, raw);
            // A standalone codec lacks the source container's metadata.
            assert_ne!(
                runtime::DataCodecRegistry::default()
                    .encode(&target, patched)
                    .unwrap(),
                expected
            );

            // Redirects apply inside the game's folder, which holds the mods folder.
            let game_dir = mods.parent().unwrap().to_path_buf();
            let in_game = |file: &str| game_dir.join(file).to_string_lossy().into_owned();
            let snapshot = || {
                let guard = runtime::lock_runtime();
                let rt = guard.as_ref().unwrap();
                let served = rt
                    .bridge
                    .vfs()
                    .resolve_open_path(&in_game(TARGET))
                    .map(fs::read);
                (served, rt.disabled_mods.clone())
            };
            // Two independent oversized values cannot be attributed to one writer.
            // The healthy Prices patch must still work alongside this failed target.
            const LABELS: &str = "Media/Data/Labels.bxml";
            let mut labels = DataNode::new("Labels");
            for attr in ["title", "detail"] {
                labels
                    .attributes
                    .insert(attr.into(), TypedValue::String("base".into()));
                let dir = mods.join(attr);
                write_manifest(
                    &dir,
                    attr,
                    serde_json::json!({
                        "dependencies": {"base_prices": ">=1.0.0"}
                    }),
                );
                fs::create_dir_all(dir.join("patches")).unwrap();
                fs::write(
                    dir.join("patches/labels.patch.json"),
                    serde_json::json!({
                        "schema_version": 1, "target": LABELS,
                        "operations": [{
                            "op": "set", "path": format!("Labels/@{attr}"),
                            "value": attr.repeat(8192), "value_type": "string"
                        }]
                    })
                    .to_string(),
                )
                .unwrap();
            }
            let labels = fablex_bxml::data_to_bxml_document(&DataDocument::new(labels))
                .unwrap()
                .to_bytes()
                .unwrap();
            // Keep the load order stable for the Prices cache key. The first pass
            // sees symbolic label patches, then the new authored base makes them concrete.
            let _ = shutdown_runtime();
            boot_stage0(Some(&mods)).unwrap();
            let cold = snapshot();
            shutdown_runtime();

            fs::write(base.join("assets").join(LABELS), &labels).unwrap();
            let read_labels = || {
                runtime::lock_runtime()
                    .as_ref()
                    .unwrap()
                    .bridge
                    .vfs()
                    .resolve_open_path(&in_game(LABELS))
                    .map(fs::read)
            };

            // Reuse the same cache, then force a real remount through plugin isolation.
            boot_stage0(Some(&mods)).unwrap();
            let warm = snapshot();
            let before = read_labels();
            let stage1 = boot_stage1();
            let (restored, disabled) = snapshot();
            let after = read_labels();
            shutdown_runtime();

            for served in [before, after] {
                assert_eq!(served.expect("missing fallback asset").unwrap(), labels);
            }
            let log = fs::read_to_string(mods.join("_runtime/logs/fablex.jsonl")).unwrap();
            let failures: Vec<_> = log
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .filter(|row| row["code"] == "FX-E203")
                .collect();
            assert_eq!(failures.len(), 2, "{failures:?}");
            for (row, phase) in failures.iter().zip(["startup", "remount"]) {
                assert_eq!(row["phase"], phase);
                assert_eq!(row["mods"], serde_json::json!([]));
                assert!(row["message"].as_str().unwrap().contains(LABELS));
                assert!(row["why"].as_str().unwrap().contains("32767"));
            }
            for (served, disabled) in [cold, warm] {
                assert!(disabled.is_empty(), "{disabled:?}");
                assert_eq!(
                    served.expect("missing patched Prices override").unwrap(),
                    expected
                );
            }
            stage1.unwrap();
            assert_eq!(disabled.len(), 1, "{disabled:?}");
            assert!(disabled.contains("adjust_prices"));
            assert_eq!(restored.expect("missing base after remount").unwrap(), raw);
            assert_eq!(fs::read(original).unwrap(), raw);
        });
    }

    #[test]
    fn authored_bxml_replacement_masks_prior_edits_and_isolation_reselects_base() {
        use fablex_bridge_api::VPath;
        use fablex_scene::{DataDocument, DataNode, ErrorCode, SceneCheckOptions, TypedValue};

        let tmp = tempdir().unwrap();
        let mods = tmp.path();
        let target = VPath::new("data/prices.bxml").unwrap();
        for (id, cost, delta) in [("first", 10, 5), ("second", 20, 2)] {
            let dir = mods.join(id);
            let mut extra = serde_json::json!({"tiers": {"assets": true}});
            if id == "second" {
                extra["dependencies"] = serde_json::json!({"first": ">=1.0.0"});
            }
            write_manifest(&dir, id, extra);
            let mut root = DataNode::new("Prices");
            root.attributes.insert("cost".into(), TypedValue::I32(cost));
            let asset = fablex_bxml::data_to_bxml_document(&DataDocument::new(root)).unwrap();
            fs::create_dir_all(dir.join("assets/data")).unwrap();
            fs::write(
                dir.join("assets/data/prices.bxml"),
                asset.to_bytes().unwrap(),
            )
            .unwrap();
            fs::create_dir_all(dir.join("patches")).unwrap();
            fs::write(
                dir.join("patches/prices.patch.json"),
                serde_json::json!({
                    "schema_version": 1, "target": target.as_str(),
                    "operations": [{"op": "add", "path": "Prices/@cost", "value": delta, "value_type": "i32"}]
                }).to_string(),
            ).unwrap();
        }
        let opts = SceneCheckOptions {
            strict: true,
            ..Default::default()
        };
        let checked = fablex_bxml::check_mods_dir(mods, &opts);
        assert!(!checked.report.ok);
        assert!(checked
            .report
            .diagnostics
            .iter()
            .any(|d| d.code == ErrorCode::FxE210));
        assert_eq!(
            checked.patched_documents[&target].root.attributes["cost"],
            TypedValue::I32(22)
        );

        // A masked exclusive claim still rejects a later edit across the replacement.
        let first = mods.join("first/patches/prices.patch.json");
        let original_patch = fs::read(&first).unwrap();
        let mut exclusive: serde_json::Value = serde_json::from_slice(&original_patch).unwrap();
        exclusive["exclusive"] = true.into();
        fs::write(&first, exclusive.to_string()).unwrap();
        let original = mods.join("second/assets/data/prices.bxml");
        let valid_bytes = fs::read(&original).unwrap();
        for malformed in [false, true] {
            if malformed {
                fs::write(&original, b"invalid").unwrap();
            }
            let rejected = fablex_bxml::check_mods_dir(mods, &SceneCheckOptions::default());
            let count = |code| {
                rejected
                    .report
                    .diagnostics
                    .iter()
                    .filter(|d| d.code == code)
                    .count()
            };
            assert_eq!(count(ErrorCode::FxE209), 1);
            assert_eq!(count(ErrorCode::FxE203), usize::from(malformed));
            assert!(!rejected.patched_documents.contains_key(&target));
            assert_eq!(
                rejected.vfs.resolve(&target).unwrap().source,
                fablex_bridge_api::OverrideSource::FilePath(original.clone())
            );
        }
        fs::write(&original, valid_bytes).unwrap();
        fs::write(first, original_patch).unwrap();

        // No effective edit: retain the exact authored file, without a cache replacement.
        let patch = mods.join("second/patches/prices.patch.json");
        let mut skipped: serde_json::Value =
            serde_json::from_slice(&fs::read(&patch).unwrap()).unwrap();
        skipped["operations"][0]["when"] = serde_json::json!({"mod_loaded": "absent"});
        fs::write(&patch, skipped.to_string()).unwrap();
        let checked = fablex_bxml::check_mods_dir(mods, &SceneCheckOptions::default());
        assert!(checked.report.ok, "{:?}", checked.report.diagnostics);
        assert_eq!(
            checked.vfs.resolve(&target).unwrap().source,
            fablex_bridge_api::OverrideSource::FilePath(original.clone())
        );
        assert!(!checked.patched_documents.contains_key(&target));

        fs::write(original, b"invalid").unwrap();
        let isolated = isolation::check_with_isolation(mods, &SceneCheckOptions::default());
        assert_eq!(isolated.outcome.report.load_order, ["first"]);
        assert_eq!(isolated.disabled[0].mod_id, "second");
        assert_eq!(isolated.disabled[0].codes, ["FX-E203"]);
        assert_eq!(
            isolated.outcome.patched_documents[&target].root.attributes["cost"],
            TypedValue::I32(15)
        );
    }

    #[test]
    fn bxml_encode_failure_isolates_only_the_effective_writer() {
        use fablex_bridge_api::VPath;
        use fablex_scene::{DataDocument, DataNode, SceneCheckOptions, TypedValue};
        use serde_json::json;

        let tmp = tempdir().unwrap();
        let mods = tmp.path();
        let base = mods.join("catalog");
        write_manifest(&base, "catalog", json!({"tiers": {"assets": true}}));
        let target = VPath::new("data/prices.bxml").unwrap();
        let mut root = DataNode::new("Prices");
        root.attributes.insert("cost".into(), TypedValue::I32(10));
        root.attributes
            .insert("label".into(), TypedValue::String("item".into()));
        let asset = fablex_bxml::data_to_bxml_document(&DataDocument::new(root)).unwrap();
        fs::create_dir_all(base.join("assets/data")).unwrap();
        fs::write(
            base.join("assets/data/prices.bxml"),
            asset.to_bytes().unwrap(),
        )
        .unwrap();

        let mut previous = "catalog";
        for (id, op) in [
            (
                "skipped",
                json!({"op":"add", "path":"Prices/@cost", "value":1,
                "when":{"mod_loaded":"absent"}}),
            ),
            (
                "same",
                json!({"op":"set", "path":"Prices/@label", "value":"item"}),
            ),
            (
                "too_long",
                json!({"op":"set", "path":"Prices/@label", "value":"x".repeat(32768)}),
            ),
            (
                "valid",
                json!({"op":"add", "path":"Prices/@cost", "value":5, "value_type":"i32"}),
            ),
        ] {
            let dir = mods.join(id);
            write_manifest(
                &dir,
                id,
                json!({"dependencies":{"catalog":">=1.0.0"}, "load_after":[previous]}),
            );
            fs::create_dir_all(dir.join("patches")).unwrap();
            fs::write(
                dir.join("patches/prices.patch.json"),
                json!({"schema_version":1, "target":target.as_str(), "operations":[op]})
                    .to_string(),
            )
            .unwrap();
            previous = id;
        }
        let opts = SceneCheckOptions::default();
        let checked = fablex_bxml::check_mods_dir(mods, &opts);
        assert!(!checked.patched_documents.contains_key(&target));
        let isolated = isolation::check_with_isolation(mods, &opts);
        assert_eq!(isolated.disabled.len(), 1, "{:?}", isolated.disabled);
        assert_eq!(isolated.disabled[0].mod_id, "too_long");
        assert_eq!(isolated.disabled[0].codes, ["FX-E203"]);
        assert_eq!(
            isolated.outcome.patched_documents[&target].root.attributes["cost"],
            TypedValue::I32(15)
        );
    }

    #[test]
    fn mod_disabled_for_missing_ids_mounts_no_files() {
        run_isolated("stage_required_ids", || {
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            let write_mod = |id: &str, requires_ids: &[&str]| {
                let dir = mods_dir.join(id);
                write_manifest(
                    &dir,
                    id,
                    serde_json::json!({ "requires_ids": requires_ids }),
                );
                fs::create_dir_all(dir.join("assets/data")).unwrap();
                fs::write(dir.join(format!("assets/data/{id}.txt")), id).unwrap();
            };
            write_mod("mod_keep", &[]);
            // No game image off Windows, so every ID is unresolved.
            write_mod("mod_needs_ids", &["player.apply_damage"]);

            let _ = shutdown_runtime();
            bootstrap_runtime_with_dir(Some(&mods_dir)).unwrap();

            let log_raw = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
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
        });
    }

    #[test]
    fn the_player_reads_on_screen_that_settings_and_mods_are_off() {
        run_isolated("stage_player_notices", || {
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            fs::create_dir_all(mods_dir.join("_config")).unwrap();
            fs::write(
                mods_dir.join("_config/fablex.toml"),
                "[ui]\noverlay_enabled = yes\n",
            )
            .unwrap();
            write_manifest(&mods_dir.join("lib"), "lib", serde_json::json!({}));
            let needs = |req: &str| serde_json::json!({ "dependencies": { "lib": req } });
            write_manifest(&mods_dir.join("new_mod"), "new_mod", needs(">=99.0.0"));
            write_manifest(&mods_dir.join("old_mod"), "old_mod", needs(">=0.1.0"));

            let _ = shutdown_runtime();
            bootstrap_runtime_with_dir(Some(&mods_dir)).unwrap();
            let notices = notice_history();
            let text = |code: &str| {
                notices
                    .iter()
                    .find(|n| n.code == code)
                    .unwrap_or_else(|| panic!("no {code} in {notices:?}"))
                    .message
                    .clone()
            };
            assert!(text("FX-W005").contains("line 2"), "{notices:?}");
            // Only the mod that asks for too much is off, not the library it asks for.
            let off = text("FX-E407");
            assert!(off.contains("1 mod is switched off"), "{off}");
            assert!(off.contains("new_mod") && off.contains("F10"), "{off}");
            shutdown_runtime();

            // Closing the game is not a failure.
            let log = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
            assert!(log.contains("\"FX-W005\""), "{log}");
            assert!(!log.contains("rollback"), "{log}");
        });
    }

    fn lua_mod(mods_dir: &std::path::Path, id: &str, script: &str) {
        let dir = mods_dir.join(id);
        write_manifest(
            &dir,
            id,
            serde_json::json!({ "tiers": { "scripts": ["scripts/main.lua"] } }),
        );
        fs::create_dir_all(dir.join("scripts")).unwrap();
        fs::write(dir.join("scripts/main.lua"), script).unwrap();
    }

    fn run_isolated(name: &str, f: impl FnOnce() + Send + 'static) {
        let _runtime_guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::Builder::new()
            .name(name.to_string())
            .stack_size(8 * 1024 * 1024)
            .spawn(f)
            .expect("spawn test thread")
            .join()
            .expect("test thread panicked");
    }

    /// `[core] runtime = "fablex"`: FableExt's own boot path, kept as the fallback.
    #[test]
    fn stage1_and_ticks_are_driven_by_present() {
        run_isolated("stage_present", || {
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            fs::create_dir_all(mods_dir.join("_config")).unwrap();
            fs::write(
                mods_dir.join("_config/fablex.toml"),
                "[core]\nruntime = \"fablex\"\n[boot]\nstage1_fallback_seconds = 0\n[dev]\nworld_ready_after_frames = 3\n",
            )
            .unwrap();
            lua_mod(
                &mods_dir,
                "ticker",
                "TICKS = 0\nREADY = 0\nPRE = 0\n\
                 function on_tick(dt) TICKS = TICKS + 1 end\n\
                 function on_world_pre_init() PRE = PRE + 1 end\n\
                 function on_world_ready() READY = READY + 1 end\n",
            );

            let _ = shutdown_runtime();
            boot_stage0(Some(&mods_dir)).unwrap();
            assert_eq!(boot_stage(), BootStage::Stage0);
            assert_eq!(fablex_is_bootstrapped(), 1);
            assert!(active_script_host().is_none(), "Lua must wait for Present");

            forzatech_bridge::frame::on_present();
            assert_eq!(boot_stage(), BootStage::Running);
            let host = active_script_host().expect("Stage 1 ran at first Present");
            for _ in 0..4 {
                forzatech_bridge::frame::on_present();
            }
            assert_eq!(frames_ticked(), 5);
            let eval = |expr: &str| host.eval_json_in_mod("ticker", "probe", expr).unwrap();
            assert_eq!(eval("return TICKS"), serde_json::json!(5));
            assert_eq!(eval("return PRE"), serde_json::json!(1));
            assert_eq!(
                eval("return READY"),
                serde_json::json!(1),
                "dev fallback fires once"
            );

            assert_eq!(notify_world_ready(), fablex_abi::FablexStatus::Ok);
            assert_eq!(eval("return READY"), serde_json::json!(2));

            // The exit hook shuts the runtime down; Present after that is a no-op.
            forzatech_bridge::frame::on_process_exit();
            assert_eq!(boot_stage(), BootStage::NotBooted);
            forzatech_bridge::frame::on_present();
            assert!(active_script_host().is_none());
        });
    }

    /// `[core] runtime = "sledgehammer"`: the same stages run through Sledgehammer's
    /// staged boot and gate, driven by the bridge's Present and ExitProcess callbacks.
    #[test]
    fn sledgehammer_runtime_boots_ticks_and_exits() {
        run_isolated("stage_sh_present", || {
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            fs::create_dir_all(mods_dir.join("_config")).unwrap();
            fs::write(
                mods_dir.join("_config/fablex.toml"),
                "[core]\nruntime = \"sledgehammer\"\n[boot]\nstage1_fallback_seconds = 0\n",
            )
            .unwrap();
            lua_mod(
                &mods_dir,
                "ticker",
                "TICKS = 0\nPRE = 0\n\
                 function on_tick(dt) TICKS = TICKS + 1 end\n\
                 function on_world_pre_init() PRE = PRE + 1 end\n",
            );

            let _ = shutdown_runtime();
            boot_stage0(Some(&mods_dir)).unwrap();
            assert_eq!(
                sledgehammer_boot::stage(),
                Some(sledgehammer_rt::BootStage::Stage0)
            );
            assert_eq!(boot_stage(), BootStage::Stage0);
            assert!(active_script_host().is_none(), "Lua must wait for Present");
            // Idempotent while booted.
            boot_stage0(Some(&mods_dir)).unwrap();

            forzatech_bridge::frame::on_present();
            assert_eq!(
                sledgehammer_boot::stage(),
                Some(sledgehammer_rt::BootStage::Running)
            );
            assert_eq!(boot_stage(), BootStage::Running);
            let host = active_script_host().expect("Stage 1 ran at first Present");
            for _ in 0..4 {
                forzatech_bridge::frame::on_present();
            }
            assert_eq!(frames_ticked(), 5);
            let eval = |expr: &str| host.eval_json_in_mod("ticker", "probe", expr).unwrap();
            assert_eq!(eval("return TICKS"), serde_json::json!(5));
            assert_eq!(eval("return PRE"), serde_json::json!(1));
            assert_eq!(tick_runtime(0.016), fablex_abi::FablexStatus::Ok);
            assert_eq!(eval("return TICKS"), serde_json::json!(6));

            let log = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
            let first: serde_json::Value =
                serde_json::from_str(log.lines().find(|l| l.contains("FX-I001")).unwrap()).unwrap();
            assert_eq!(first["runtime"], "sledgehammer");
            assert!(!log.contains("FX-W004"), "{log}");
            assert!(log.contains("\"trigger\":\"present\""), "{log}");

            forzatech_bridge::frame::on_process_exit();
            assert_eq!(boot_stage(), BootStage::NotBooted);
            assert_eq!(
                sledgehammer_boot::stage(),
                Some(sledgehammer_rt::BootStage::NotBooted)
            );
            forzatech_bridge::frame::on_present();
            assert!(active_script_host().is_none());
            assert_eq!(tick_runtime(0.016), fablex_abi::FablexStatus::ErrNotFound);
            let log = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
            assert!(log.contains("FX-I006"), "{log}");
        });
    }

    /// Sledgehammer's gate refuses with FableExt's kill switch and logs `FX-E501`.
    #[test]
    fn sledgehammer_runtime_honours_the_kill_switch() {
        run_isolated("stage_sh_kill", || {
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            fs::create_dir_all(mods_dir.join("_config")).unwrap();
            fs::write(
                mods_dir.join("_config/fablex.toml"),
                "[core]\nruntime = \"sledgehammer\"\n",
            )
            .unwrap();
            fs::write(mods_dir.join("_config/DISABLE_FABLEX"), "").unwrap();

            let _ = shutdown_runtime();
            let err = boot_stage0(Some(&mods_dir)).unwrap_err();
            assert!(err.starts_with("FX-E501"), "{err}");
            assert_eq!(boot_stage(), BootStage::NotBooted);
            let log = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
            assert!(log.contains("FX-E501"), "{log}");
            assert!(
                !log.contains("FX-I001"),
                "nothing boots past the gate: {log}"
            );

            // Removing the switch and booting again arms (a shut-down boot is replaced).
            fs::remove_file(mods_dir.join("_config/DISABLE_FABLEX")).unwrap();
            boot_stage0(Some(&mods_dir)).unwrap();
            assert_eq!(boot_stage(), BootStage::Stage0);
            let _ = shutdown_runtime();
            assert_eq!(boot_stage(), BootStage::NotBooted);
        });
    }

    /// `[safety] kill_switch = true` holds on both runtimes when something else in the file is
    /// broken (`#329`).
    #[test]
    fn config_kill_switch_survives_other_broken_settings() {
        run_isolated("stage_kill_config", || {
            let store = "allow_store_build = \"yes\"\n";
            for config in [
                format!(
                    "[core]\nruntime = \"sledgehammer\"\n[safety]\nkill_switch = true\n{store}"
                ),
                format!("[core]\nruntime = \"fablex\"\n[safety]\nkill_switch = true\n{store}"),
                "[ui]\noverlay_enabled = tru\n[safety]\nkill_switch = true\n".to_owned(),
            ] {
                let tmp = tempdir().unwrap();
                let mods_dir = tmp.path().join("FableExtMods");
                fs::create_dir_all(mods_dir.join("_config")).unwrap();
                fs::write(mods_dir.join("_config/fablex.toml"), &config).unwrap();
                let _ = shutdown_runtime();
                let err = boot_stage0(Some(&mods_dir)).unwrap_err();
                assert!(err.contains("FX-E501"), "{config}: {err}");
                assert_eq!(boot_stage(), BootStage::NotBooted);
                let log = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
                assert!(!log.contains("FX-I001"), "{config}: {log}");
            }
        });
    }

    fn assert_fallback_boot(
        mods_dir: &std::path::Path,
        mod_id: &str,
        probe: &str,
        expected: serde_json::Value,
    ) {
        assert_eq!(boot_stage(), BootStage::Running);
        let host = active_script_host().expect("fallback Stage 1 started the script host");
        assert_eq!(
            host.eval_json_in_mod(mod_id, "probe", probe).unwrap(),
            expected
        );
        drop(host);

        // Running can precede the final log flush. Shutdown joins the writer.
        assert_eq!(shutdown_runtime(), fablex_abi::FablexStatus::Ok);
        assert_eq!(boot_stage(), BootStage::NotBooted);
        let log = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
        let records: Vec<serde_json::Value> = log
            .lines()
            .map(|line| serde_json::from_str(line).unwrap_or_else(|err| panic!("{err}: {line}")))
            .collect();
        assert!(
            records.iter().any(|r| r["code"] == "FX-W003"),
            "missing FX-W003: {log}"
        );
        assert!(
            records
                .iter()
                .any(|r| r["code"] == "FX-I003" && r["trigger"] == "fallback-timer"),
            "missing fallback-timer Stage 1 FX-I003: {log}"
        );
    }

    /// No Present: Sledgehammer's fallback timer runs Stage 1 and FableExt logs `FX-W003`.
    #[test]
    fn sledgehammer_runtime_stage1_fallback_timer() {
        run_isolated("stage_sh_fallback", || {
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            fs::create_dir_all(mods_dir.join("_config")).unwrap();
            fs::write(
                mods_dir.join("_config/fablex.toml"),
                "[core]\nruntime = \"sledgehammer\"\n[boot]\nstage1_fallback_seconds = 1\n",
            )
            .unwrap();
            lua_mod(&mods_dir, "idle", "X = 1\n");

            let _ = shutdown_runtime();
            boot_stage0(Some(&mods_dir)).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while boot_stage() != BootStage::Running && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            assert_fallback_boot(&mods_dir, "idle", "return X", serde_json::json!(1));
        });
    }

    #[test]
    fn world_scheduler_on_fablex() {
        run_isolated("world_scheduler", || check_world_scheduler("fablex"));
    }

    #[test]
    fn world_scheduler_on_sledgehammer() {
        run_isolated("world_scheduler_sh", || {
            check_world_scheduler("sledgehammer")
        });
    }

    fn check_world_scheduler(core: &str) {
        use crate::lifecycle::{push_event, LifecycleEvent, LifecycleKind};
        let tmp = tempdir().unwrap();
        let mods = tmp.path().join("FableExtMods");
        fs::create_dir_all(mods.join("_config")).unwrap();
        fs::write(
            mods.join("_config/fablex.toml"),
            format!("[core]\nruntime = \"{core}\"\n"),
        )
        .unwrap();
        lua_mod(
            &mods,
            "slots",
            r#"
            loads, events = 0, ""
            local function later(label)
                fablex.after(0, function() events = events .. label end, "world")
            end
            fablex.hooks.on("save_load", function() later("H") end)
            function on_load()
                loads = loads + 1
                later(tostring(loads))
            end
            function on_world_ready() later("R") end
            fablex.after(0, function() events = events .. "S" end, "session")
        "#,
        );
        let _ = shutdown_runtime();
        let _ = crate::lifecycle::drain_events();
        bootstrap_runtime_with_dir(Some(&mods)).unwrap();
        let host = active_script_host().unwrap();
        let history = || {
            host.eval_json_in_mod("slots", "probe", "return events")
                .unwrap()
        };
        let a = tmp.path().join("a.sav");
        let b = tmp.path().join("b.sav");
        fs::write(&a, b"slot a").unwrap();
        fs::write(&b, b"slot b").unwrap();
        for slot in [&a, &b, &a, &a] {
            notify_game_loaded(slot).unwrap();
            assert_eq!(notify_world_ready(), fablex_abi::FablexStatus::Ok);
        }
        assert_eq!(tick_runtime(0.25), fablex_abi::FablexStatus::Ok);
        assert_eq!(history(), serde_json::json!("SH4R"));

        // The outgoing lease callback runs against A, but its timer must not reach B.
        host.exec_in_mod(
            "slots",
            "lease",
            r#"
            released = ""
            function hold(owner)
                fablex.cosave.set("owner", owner)
                lease = assert(fablex.leases.acquire{ kind = "input", on_release = function(ev)
                    released = released .. ev.reason .. ":" .. fablex.cosave.get("owner")
                    fablex.after(0, function() events = events .. "STALE" end, "world")
                end })
            end
            hold("A")
        "#,
        )
        .unwrap();
        notify_game_loaded(&b).unwrap();
        assert_eq!(
            host.eval_json_in_mod("slots", "release", "return released")
                .unwrap(),
            serde_json::json!("save_load:A")
        );
        assert_eq!(notify_world_ready(), fablex_abi::FablexStatus::Ok);
        assert_eq!(tick_runtime(0.25), fablex_abi::FablexStatus::Ok);
        assert_eq!(history(), serde_json::json!("SH4RH5R"));

        // A pathless load cannot pair a co-save, but it still ends this world.
        notify_game_loaded(&b).unwrap();
        host.exec_in_mod("slots", "lease", r#"hold("B")"#).unwrap();
        push_event(LifecycleEvent {
            kind: LifecycleKind::Loaded,
            path: None,
        });
        assert_eq!(tick_runtime(0.25), fablex_abi::FablexStatus::Ok);
        assert_eq!(history(), serde_json::json!("SH4RH5R"));
        assert_eq!(notify_world_ready(), fablex_abi::FablexStatus::Ok);
        assert_eq!(notify_world_ready(), fablex_abi::FablexStatus::Ok);
        assert_eq!(tick_runtime(0.25), fablex_abi::FablexStatus::Ok);
        assert_eq!(history(), serde_json::json!("SH4RH5RR"));
        assert_eq!(
            host.eval_json_in_mod("slots", "release", "return released")
                .unwrap(),
            serde_json::json!("save_load:Asave_load:B")
        );
        shutdown_runtime();
    }

    #[test]
    fn lifecycle_hook_events_drive_world_ready_and_cosaves() {
        use crate::lifecycle::{push_event, LifecycleEvent, LifecycleKind};
        run_isolated("stage_lifecycle", || {
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            let saves = tmp.path().join("Saves");
            fs::create_dir_all(mods_dir.join("_config")).unwrap();
            fs::create_dir_all(&saves).unwrap();
            fs::write(
                mods_dir.join("_config/fablex.toml"),
                format!(
                    "[boot]\nstage1_fallback_seconds = 0\n[lifecycle]\nsave_dir = '{}'\n",
                    saves.display()
                ),
            )
            .unwrap();
            lua_mod(
                &mods_dir,
                "events",
                "READY = 0\nSAVED = 0\nLOADED = 0\n\
                 function on_world_ready() READY = READY + 1 end\n\
                 function on_save() SAVED = SAVED + 1 end\n\
                 function on_load() LOADED = LOADED + 1 end\n",
            );
            let _ = shutdown_runtime();
            let _ = crate::lifecycle::drain_events();
            boot_stage0(Some(&mods_dir)).unwrap();
            forzatech_bridge::frame::on_present();
            let host = active_script_host().unwrap();
            let eval = |expr: &str| host.eval_json_in_mod("events", "probe", expr).unwrap();

            // A world-loaded hook call is applied on the next frame, not on the game thread.
            push_event(LifecycleEvent {
                kind: LifecycleKind::WorldLoaded,
                path: None,
            });
            assert_eq!(eval("return READY"), serde_json::json!(0));
            forzatech_bridge::frame::on_present();
            assert_eq!(eval("return READY"), serde_json::json!(1));

            // A save with a path from the hooked call writes its co-save.
            let slot1 = saves.join("slot1.sav");
            fs::write(&slot1, b"save").unwrap();
            push_event(LifecycleEvent {
                kind: LifecycleKind::Saved,
                path: Some(slot1.clone()),
            });
            forzatech_bridge::frame::on_present();
            assert_eq!(eval("return SAVED"), serde_json::json!(1));
            assert!(cosave_in(&saves, "slot1.sav", "").is_file());

            // Without a path, the newest file in lifecycle.save_dir is used.
            std::thread::sleep(std::time::Duration::from_millis(30));
            fs::write(saves.join("slot2.sav"), b"save").unwrap();
            push_event(LifecycleEvent {
                kind: LifecycleKind::Saved,
                path: None,
            });
            forzatech_bridge::frame::on_present();
            assert!(cosave_in(&saves, "slot2.sav", "").is_file());

            // A later load in the same batch makes an after-only save unsafe,
            // even if the newest-file fallback resolves the slot.
            std::thread::sleep(std::time::Duration::from_millis(30));
            fs::write(saves.join("slot3.sav"), b"another save").unwrap();
            push_event(LifecycleEvent {
                kind: LifecycleKind::Saved,
                path: None,
            });
            push_event(LifecycleEvent {
                kind: LifecycleKind::Loaded,
                path: Some(slot1),
            });
            forzatech_bridge::frame::on_present();
            assert!(!cosave_in(&saves, "slot3.sav", "").exists());
            assert_eq!(eval("return SAVED"), serde_json::json!(2));
            assert_eq!(eval("return LOADED"), serde_json::json!(1));

            forzatech_bridge::frame::on_process_exit();
        });
    }

    /// The co-save folder of the installation that a test made next to (or above) `save`,
    /// ready for the test to put files in.
    fn cosave_folder_for(save: &std::path::Path) -> fablex_sdk::CoSaveFolder {
        let mut mods = save.ancestors().map(|dir| dir.join("FableExtMods"));
        let mods = mods.find(|dir| dir.is_dir()).expect("no installation");
        let folder = fablex_sdk::CoSaveFolder::new(&mods);
        folder.prepare(save).unwrap();
        folder
    }

    fn cosave_path_for_save(save: &std::path::Path) -> std::path::PathBuf {
        cosave_folder_for(save).cosave_path(save)
    }

    fn pending_cosave_path_for_save(save: &std::path::Path) -> std::path::PathBuf {
        cosave_folder_for(save).pending_path(save)
    }

    /// The co-save of `saves/name`, or a file kept beside it (`.corrupt`, `.unread`).
    fn cosave_in(saves: &std::path::Path, name: &str, suffix: &str) -> std::path::PathBuf {
        let mut path = cosave_path_for_save(&saves.join(name)).into_os_string();
        path.push(suffix);
        path.into()
    }

    mod pending_save;

    #[test]
    fn level0_file_hook_writes_paired_cosave_without_save_function_hook() {
        run_isolated("stage_level0_save", || {
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            let saves = tmp.path().join("Saves");
            fs::create_dir_all(mods_dir.join("_config")).unwrap();
            fs::create_dir_all(&saves).unwrap();
            fs::write(
                mods_dir.join("_config/fablex.toml"),
                format!(
                    "[boot]\nstage1_fallback_seconds = 0\n[lifecycle]\nsave_dir = '{}'\n",
                    saves.display()
                ),
            )
            .unwrap();
            lua_mod(
                &mods_dir,
                "level0_mod",
                "function on_save() fablex.cosave.set('note', 'from_level0') end\n",
            );

            let _ = shutdown_runtime();
            let _ = crate::lifecycle::drain_events();
            boot_stage0(Some(&mods_dir)).unwrap();
            forzatech_bridge::frame::on_present();

            // Simulate the game writing a save inside `save_dir` through the file hook only
            // (no `game.save_game` hook installed, no `notify_game_saved` called).
            let slot = saves.join("slot1.sav");
            let observed = fablex_bridge_api::level0_save_observer().observe_path(&slot, true);
            assert_eq!(observed, Some(fablex_bridge_api::SaveFileEventKind::Write));
            fs::write(&slot, b"level0-mock-save-bytes").unwrap();

            // Tick frames so the Level 0 observer starts `.pending` and the reconciler binds it
            // once the file's stat settles.
            forzatech_bridge::frame::on_present();
            forzatech_bridge::frame::on_present();

            let sidecar = cosave_in(&saves, "slot1.sav", "");
            assert!(sidecar.is_file(), "Level 0 trigger must write a co-save");
            let expected_hash = fablex_sdk::hash_file_sha256(&slot).unwrap();
            let hdr = fablex_sdk::CoSaveStore::read_header_from_file(&sidecar).unwrap();
            assert_eq!(hdr.save_hash, Some(expected_hash));
            let store = fablex_sdk::CoSaveStore::load_from_file(&sidecar).unwrap();
            assert_eq!(
                store
                    .scoped("level0_mod")
                    .unwrap()
                    .get_json::<String>("note")
                    .unwrap()
                    .as_deref(),
                Some("from_level0")
            );

            forzatech_bridge::frame::on_process_exit();
        });
    }

    #[test]
    fn suspension_produces_exactly_one_core_notice() {
        run_isolated("stage_suspend_notice", || {
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            fs::create_dir_all(mods_dir.join("_config")).unwrap();
            fs::write(
                mods_dir.join("_config/fablex.toml"),
                "[boot]\nstage1_fallback_seconds = 0\n\
                 [supervisor]\nstrikes_to_suspend = 3\nsuspend_frames = 4\nmax_suspensions = 2\n",
            )
            .unwrap();
            lua_mod(
                &mods_dir,
                "noisy_mod",
                "function on_tick(dt) error('boom') end\n",
            );

            let _ = shutdown_runtime();
            boot_stage0(Some(&mods_dir)).unwrap();
            // Frame 1 boots Stage 1; ticks 1..=3 trigger 3 script errors -> suspension on tick 3.
            for _ in 0..4 {
                forzatech_bridge::frame::on_present();
            }
            let susp: Vec<_> = notice_history()
                .into_iter()
                .filter(|n| n.code == "FX-W430" && n.mod_id.as_deref() == Some("noisy_mod"))
                .collect();
            assert_eq!(
                susp.len(),
                1,
                "a suspension must produce exactly one FX-W430 notice, got {susp:?}"
            );

            // Advance past suspend_frames so it resumes cleanly and emits one FX-I430 notice.
            for _ in 0..5 {
                forzatech_bridge::frame::on_present();
            }
            let resumed: Vec<_> = notice_history()
                .into_iter()
                .filter(|n| n.code == "FX-I430" && n.mod_id.as_deref() == Some("noisy_mod"))
                .collect();
            assert_eq!(
                resumed.len(),
                1,
                "resuming must produce exactly one FX-I430 notice, got {resumed:?}"
            );
            forzatech_bridge::frame::on_process_exit();
        });
    }

    #[test]
    fn stage1_fallback_runs_without_present() {
        run_isolated("stage_fallback", || {
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            fs::create_dir_all(mods_dir.join("_config")).unwrap();
            fs::write(
                mods_dir.join("_config/fablex.toml"),
                "[core]\nruntime = \"fablex\"\n[boot]\nstage1_fallback_seconds = 1\n",
            )
            .unwrap();
            lua_mod(&mods_dir, "quiet", "LOADED = true\n");
            let _ = shutdown_runtime();
            boot_stage0(Some(&mods_dir)).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while boot_stage() != BootStage::Running && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            assert_fallback_boot(&mods_dir, "quiet", "return LOADED", serde_json::json!(true));
        });
    }

    #[test]
    fn allowlist_keeps_other_executables_passive() {
        run_isolated("stage_allowlist", || {
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            fs::create_dir_all(mods_dir.join("_config")).unwrap();
            fs::write(
                mods_dir.join("_config/fablex.toml"),
                "[boot]\nallowed_exes = [\"SomeOtherGame.exe\"]\n",
            )
            .unwrap();
            let _ = shutdown_runtime();
            let err = boot_stage0(Some(&mods_dir)).unwrap_err();
            assert!(err.contains("FX-W001"), "{err}");
            assert_eq!(boot_stage(), BootStage::NotBooted);
            assert!(!mods_dir.join("_runtime").exists());
        });
    }

    const EXE_NAME_CHILD_ENV: &str = "FABLEX_TEST_EXE_NAME_MODS_DIR";

    /// Runs inside the renamed copy that [`crash_reporters_stay_passive_and_games_boot`] starts.
    #[test]
    fn exe_name_child() {
        let Some(mods_dir) = std::env::var_os(EXE_NAME_CHILD_ENV) else {
            return;
        };
        run_isolated("exe_name_child", move || {
            match boot_stage0(Some(std::path::Path::new(&mods_dir))) {
                Ok(()) => println!("RESULT booted"),
                Err(e) => {
                    println!("RESULT {e}");
                    println!("STATUS {}", fablex_bootstrap());
                }
            }
            let _ = shutdown_runtime();
        });
    }

    /// A game's crash reporter loads FableExt from the game's folder while the game runs. Both
    /// runtimes must leave it alone, and must still boot in a game whatever its name is.
    #[test]
    fn crash_reporters_stay_passive_and_games_boot() {
        let tmp = tempdir().unwrap();
        for (exe, boots) in [
            ("REDEngineErrorReporter.exe", false),
            ("FableCrashReporter.exe", false),
            ("Fable.exe", true),
            ("Albion-Win64-Shipping.exe", true),
        ] {
            let program = tmp.path().join(exe);
            let this = std::env::current_exe().unwrap();
            if fs::hard_link(&this, &program).is_err() {
                fs::copy(&this, &program).unwrap();
            }
            for runtime in ["sledgehammer", "fablex"] {
                let mods_dir = tmp.path().join(format!("{exe}-{runtime}"));
                fs::create_dir_all(mods_dir.join("_config")).unwrap();
                fs::write(
                    mods_dir.join("_config/fablex.toml"),
                    format!("[core]\nruntime = \"{runtime}\"\n"),
                )
                .unwrap();
                let out = std::process::Command::new(&program)
                    .args(["--exact", "tests::exe_name_child", "--nocapture"])
                    .env(EXE_NAME_CHILD_ENV, &mods_dir)
                    .output()
                    .unwrap();
                let text = String::from_utf8_lossy(&out.stdout);
                let expected = if boots {
                    "RESULT booted"
                } else {
                    "RESULT FX-W001"
                };
                assert!(text.contains(expected), "{exe} on {runtime}: {text}");
                // The doctor knows this status as "not the game".
                assert_eq!(text.contains("STATUS -2"), !boots, "{exe}: {text}");
                assert_eq!(
                    mods_dir.join("_runtime").exists(),
                    boots,
                    "{exe} on {runtime}"
                );
            }
        }
    }

    #[test]
    fn kill_switch_file_stops_stage0_before_any_hook() {
        run_isolated("stage_kill_switch", || {
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            lua_mod(&mods_dir, "quiet", "REV = 1\n");
            fs::create_dir_all(mods_dir.join("_config")).unwrap();
            fs::write(
                mods_dir.join("_config/fablex.toml"),
                "[core]\nruntime = \"fablex\"\n",
            )
            .unwrap();
            fs::write(mods_dir.join("_config/DISABLE_FABLEX"), "").unwrap();
            let _ = shutdown_runtime();
            let err = boot_stage0(Some(&mods_dir)).unwrap_err();
            assert!(err.contains("FX-E501"), "{err}");
            assert_eq!(boot_stage(), BootStage::NotBooted);
            assert!(active_script_host().is_none());
            let log = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
            assert!(log.contains("\"FX-E501\""), "{log}");
            assert!(log.contains("\"stage\":\"stage0\""), "{log}");
            assert!(
                !log.contains("FX-I001"),
                "Stage 0 must not have started: {log}"
            );
        });
    }

    #[test]
    fn hot_reload_is_off_without_the_dev_flag() {
        run_isolated("stage_no_hot_reload", || {
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            lua_mod(&mods_dir, "quiet", "REV = 1\n");
            let _ = shutdown_runtime();
            bootstrap_runtime_with_dir(Some(&mods_dir)).unwrap();
            fs::write(mods_dir.join("quiet/scripts/main.lua"), "REV = 2\n").unwrap();
            assert!(poll_hot_reloads_now().is_empty());
            let host = active_script_host().unwrap();
            assert_eq!(
                host.eval_json_in_mod("quiet", "rev", "return REV").unwrap(),
                serde_json::json!(1)
            );
            shutdown_runtime();
        });
    }

    #[test]
    fn cosave_is_written_next_to_the_save_and_restored_on_load() {
        run_isolated("stage_cosave", || {
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            let saves = tmp.path().join("saves");
            fs::create_dir_all(&saves).unwrap();
            lua_mod(
                &mods_dir,
                "keeper",
                "GOLD = 0\nSAVES = 0\nLOADS = 0\n\
                 function on_save() SAVES = SAVES + 1; fablex.cosave.set('gold', GOLD) end\n\
                 function on_load() LOADS = LOADS + 1; GOLD = fablex.cosave.get('gold') or -1 end\n",
            );
            let save = saves.join("slot1.sav");
            fs::write(&save, b"game save bytes").unwrap();

            let _ = shutdown_runtime();
            bootstrap_runtime_with_dir(Some(&mods_dir)).unwrap();
            let host = active_script_host().unwrap();
            host.exec_in_mod("keeper", "set_gold", "GOLD = 1234")
                .unwrap();
            let sidecar = notify_game_saved(&save).unwrap();
            assert_eq!(sidecar, cosave_in(&saves, "slot1.sav", ""));
            assert!(sidecar.is_file());

            // A fresh session starts empty until the game loads that save.
            shutdown_runtime();
            bootstrap_runtime_with_dir(Some(&mods_dir)).unwrap();
            let host = active_script_host().unwrap();
            let eval = |e: &str| host.eval_json_in_mod("keeper", "probe", e).unwrap();
            assert_eq!(eval("return GOLD"), serde_json::json!(0));
            notify_game_loaded(&save).unwrap();
            assert_eq!(eval("return GOLD"), serde_json::json!(1234));
            assert_eq!(eval("return LOADS"), serde_json::json!(1));

            // A save without a sidecar loads with an empty co-save.
            let other = saves.join("slot2.sav");
            fs::write(&other, b"x").unwrap();
            notify_game_loaded(&other).unwrap();
            assert_eq!(eval("return GOLD"), serde_json::json!(-1));

            // A corrupt sidecar is moved aside and never blocks the load.
            fs::write(cosave_in(&saves, "slot1.sav", ""), b"garbage").unwrap();
            notify_game_loaded(&save).unwrap();
            assert!(cosave_in(&saves, "slot1.sav", ".corrupt").is_file());
            assert_eq!(eval("return GOLD"), serde_json::json!(-1));
            let log = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
            assert!(log.contains("FX-E403"));

            // An I/O error (here: the sidecar is a directory) leaves the file in place, and
            // the next save refuses to move or replace a directory.
            let locked = saves.join("slot3.sav");
            fs::write(&locked, b"x").unwrap();
            fs::create_dir_all(cosave_in(&saves, "slot3.sav", "")).unwrap();
            notify_game_loaded(&locked).unwrap();
            assert!(cosave_in(&saves, "slot3.sav", "").is_dir());
            assert!(!cosave_in(&saves, "slot3.sav", ".corrupt").exists());
            assert!(notify_game_saved(&locked).is_err());
            assert!(cosave_in(&saves, "slot3.sav", "").is_dir());
            assert!(!cosave_in(&saves, "slot3.sav", ".unread").exists());
            shutdown_runtime();
        });
    }

    #[test]
    fn cosave_pairing_protocol_walks_every_row_of_the_decision_table() {
        run_isolated("stage_cosave_pairing", || {
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            let saves = tmp.path().join("saves");
            fs::create_dir_all(&saves).unwrap();
            lua_mod(
                &mods_dir,
                "keeper",
                "GOLD = 0\nSAVES = 0\nLAST_EVENT_PAIRING = ''\n\
                 fablex.events.on('fablex.game.loaded', function(p) LAST_EVENT_PAIRING = p.pairing or '' end)\n\
                 function on_save() SAVES = SAVES + 1; fablex.cosave.set('gold', GOLD) end\n\
                 function on_load() GOLD = fablex.cosave.get('gold') or -1 end\n",
            );

            let slot1 = saves.join("slot1.sav");
            fs::write(&slot1, b"save payload version 1").unwrap();

            let _ = shutdown_runtime();
            bootstrap_runtime_with_dir(Some(&mods_dir)).unwrap();
            let host = active_script_host().unwrap();
            assert_eq!(
                host.eval_json_in_mod("keeper", "cap", "return fablex.has('cosave.pairing')")
                    .unwrap(),
                serde_json::json!(true)
            );
            host.exec_in_mod("keeper", "set1", "GOLD = 111").unwrap();
            notify_game_saved(&slot1).unwrap();

            // Row 1 (Paired): exact hash match on slot1.
            notify_game_loaded(&slot1).unwrap();
            assert_eq!(
                host.eval_json_in_mod(
                    "keeper",
                    "p1",
                    "return {GOLD, fablex.cosave.pairing(), LAST_EVENT_PAIRING}"
                )
                .unwrap(),
                serde_json::json!([111, "paired", "paired"])
            );

            // Row 2 (Repaired / FX-I034): rename slot1.sav -> rotated.sav while its co-save remains.
            let rotated = saves.join("rotated.sav");
            fs::copy(&slot1, &rotated).unwrap();
            notify_game_loaded(&rotated).unwrap();
            assert_eq!(
                host.eval_json_in_mod(
                    "keeper",
                    "p2",
                    "return {GOLD, fablex.cosave.pairing(), LAST_EVENT_PAIRING}"
                )
                .unwrap(),
                serde_json::json!([111, "repaired", "repaired"])
            );
            let log = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
            assert!(log.contains("FX-I034"), "expected FX-I034 in log");

            // Cancelled save (Finalize::Discard): before-save writes .pending, save bytes stay
            // unchanged, after-save discards .pending and leaves its co-save at 111.
            host.exec_in_mod(
                "keeper",
                "set_cancel",
                "fablex.cosave.set('gold', 999); GOLD = 999",
            )
            .unwrap();
            let saves_before_step1 = host
                .eval_json_in_mod("keeper", "sb", "return SAVES")
                .unwrap();
            let pending_path = notify_game_saving(&slot1).unwrap();
            assert!(pending_path.is_file());
            // Step 1 must run NO Lua scripts.
            assert_eq!(
                host.eval_json_in_mod("keeper", "sa", "return SAVES")
                    .unwrap(),
                saves_before_step1
            );
            // Save bytes unchanged -> cancelled!
            notify_game_saved(&slot1).unwrap();
            assert!(!pending_path.exists());
            notify_game_loaded(&slot1).unwrap();
            assert_eq!(
                host.eval_json_in_mod(
                    "keeper",
                    "after_cancel",
                    "return {GOLD, fablex.cosave.pairing()}"
                )
                .unwrap(),
                serde_json::json!([111, "paired"])
            );

            // Row 3 (AdoptPending / FX-I035): killed between step 1 and step 2 after game wrote new save.
            host.exec_in_mod(
                "keeper",
                "set_adopt",
                "fablex.cosave.set('gold', 222); GOLD = 222",
            )
            .unwrap();
            let pending_path = notify_game_saving(&slot1).unwrap();
            assert!(pending_path.is_file());
            fs::write(&slot1, b"save payload version 2 after crash").unwrap();
            // Simulate process restart without step 2 ever running.
            shutdown_runtime();
            bootstrap_runtime_with_dir(Some(&mods_dir)).unwrap();
            let host = active_script_host().unwrap();
            notify_game_loaded(&slot1).unwrap();
            assert!(
                !pending_path.exists(),
                "pending file must be bound and removed"
            );
            assert_eq!(
                host.eval_json_in_mod(
                    "keeper",
                    "p3",
                    "return {GOLD, fablex.cosave.pairing(), LAST_EVENT_PAIRING}"
                )
                .unwrap(),
                serde_json::json!([222, "adopted", "adopted"])
            );
            let log = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
            assert!(log.contains("FX-I035"), "expected FX-I035 in log");

            // Row 4 (Stale / FX-W036) under default on_unpaired = "warn": replace save bytes without updating co-save.
            fs::write(&slot1, b"completely different save bytes").unwrap();
            notify_game_loaded(&slot1).unwrap();
            assert_eq!(
                host.eval_json_in_mod(
                    "keeper",
                    "p4",
                    "return {GOLD, fablex.cosave.pairing(), LAST_EVENT_PAIRING}"
                )
                .unwrap(),
                serde_json::json!([222, "stale", "stale"])
            );
            let log = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
            assert!(log.contains("FX-W036"), "expected FX-W036 in log");

            // Row 4 under on_unpaired = "start_empty": skips stale co-save and starts fresh.
            shutdown_runtime();
            fs::create_dir_all(mods_dir.join("_config")).unwrap();
            fs::write(
                mods_dir.join("_config/fablex.toml"),
                "[cosave]\non_unpaired = \"start_empty\"\n",
            )
            .unwrap();
            bootstrap_runtime_with_dir(Some(&mods_dir)).unwrap();
            let host = active_script_host().unwrap();
            notify_game_loaded(&slot1).unwrap();
            assert_eq!(
                host.eval_json_in_mod(
                    "keeper",
                    "p4e",
                    "return {GOLD, fablex.cosave.pairing(), LAST_EVENT_PAIRING}"
                )
                .unwrap(),
                serde_json::json!([-1, "fresh", "fresh"])
            );

            // Row 5 (Fresh): save copied into an isolated folder with no co-save.
            let isolated = tmp.path().join("isolated_saves");
            fs::create_dir_all(&isolated).unwrap();
            let lone_save = isolated.join("fresh.sav");
            fs::write(&lone_save, b"brand new vanilla save").unwrap();
            notify_game_loaded(&lone_save).unwrap();
            assert_eq!(
                host.eval_json_in_mod(
                    "keeper",
                    "p5",
                    "return {GOLD, fablex.cosave.pairing(), LAST_EVENT_PAIRING}"
                )
                .unwrap(),
                serde_json::json!([-1, "fresh", "fresh"])
            );
            shutdown_runtime();
        });
    }

    fn assert_quest_save_writable(host: &fablex_script::ScriptHost) {
        assert!(!host.is_save_disabled("quest_mod"));
        runtime::with_native_api_for_test(|api| {
            let scoped = api.cosave_for("quest_mod").unwrap();
            scoped.set("control", b"ok").unwrap();
            assert!(scoped.delete("control").unwrap());
            let actor = scoped.actor(77).unwrap();
            actor.set("mood", b"calm").unwrap();
            assert!(actor.delete("mood").unwrap());
        });
        host.exec_in_mod(
            "quest_mod",
            "writes",
            r#"
            local actor = fablex.cosave.actor(77)
            actor.set('mood', 'calm')
            assert(actor.delete('mood'))
            fablex.cosave.set('control', 'ok')
            assert(fablex.cosave.delete('control'))
        "#,
        )
        .unwrap();
    }

    fn assert_quest_save_protected(host: &fablex_script::ScriptHost) {
        assert!(host.is_save_disabled("quest_mod"));
        host.morphs()
            .load_channels_for_tests(&[("height", 0.0, 1.0)], &["quest_mod"]);
        let before = host.cosave().lock().unwrap().clone();
        runtime::with_native_api_for_test(|api| {
            let api = api.with_mod_id("quest_mod").unwrap();
            let scoped = api.cosave().unwrap();
            let actor = scoped.actor(77).unwrap();
            assert_eq!(scoped.get("stage").unwrap().unwrap(), br#""v3_endgame""#);
            assert_eq!(actor.get("mood").unwrap().unwrap(), br#""alert""#);
            for err in [
                scoped.set("stage", b"overwrite").unwrap_err(),
                scoped.delete("stage").unwrap_err(),
                actor.set("mood", b"overwrite").unwrap_err(),
                actor.delete("mood").unwrap_err(),
                api.morph_set(77, "height", 0.5, Default::default())
                    .unwrap_err(),
                api.morph_clear(77, Some("height")).unwrap_err(),
            ] {
                assert_eq!(
                    err.to_status(),
                    fablex_abi::FablexStatus::ErrPermissionDenied
                );
            }
            let reply = api
                .actuate("SetWorldFlag", r#"{"flag":"quest_mod:done","value":true}"#)
                .unwrap();
            let result: serde_json::Value = serde_json::from_str(&reply).unwrap();
            assert_eq!(result["reason"], "suspended");
        });
        host.exec_in_mod(
            "quest_mod",
            "top_level",
            r#"
            local function denied(fn, ...)
                local ok, err = pcall(fn, ...)
                assert(not ok and string.find(tostring(err), 'disabled for this save', 1, true))
            end
            local actor = fablex.cosave.actor(77)
            denied(fablex.cosave.set, 'stage', 'overwrite')
            denied(fablex.cosave.delete, 'stage')
            denied(actor.set, 'mood', 'overwrite')
            denied(actor.delete, 'mood')
            assert(actor.get('mood') == 'alert')
        "#,
        )
        .unwrap();
        assert_eq!(
            *host.cosave().lock().unwrap(),
            before,
            "including pending journal entries"
        );
        runtime::with_native_api_for_test(|api| {
            let other = api.cosave_for("other_mod").unwrap();
            other.set("control", b"ok").unwrap();
            assert!(other.delete("control").unwrap());
        });
    }

    #[test]
    fn cosave_schema_downgrade_disables_mod_for_save_and_preserves_parked_data() {
        run_isolated("cosave_downgrade_fablex", || {
            check_cosave_schema_downgrade("fablex");
        });
    }

    #[test]
    fn sledgehammer_cosave_schema_downgrade_preserves_parked_data() {
        run_isolated("cosave_downgrade_sledgehammer", || {
            check_cosave_schema_downgrade("sledgehammer");
        });
    }

    fn check_cosave_schema_downgrade(runtime_name: &str) {
        let tmp = tempdir().unwrap();
        let mods_dir = tmp.path().join("FableExtMods");
        fs::create_dir_all(mods_dir.join("_config")).unwrap();
        fs::write(
            mods_dir.join("_config/fablex.toml"),
            format!("[core]\nruntime = \"{runtime_name}\"\n[cosave]\norphan_keep_saves = 0\nparked_bytes_max = 1\n"),
        )
        .unwrap();
        let saves = tmp.path().join("saves");
        fs::create_dir_all(&saves).unwrap();

        let write_mod_with_schema = |schema: u32| {
            let dir = mods_dir.join("quest_mod");
            fs::create_dir_all(dir.join("scripts")).unwrap();
            fs::write(
                    dir.join("manifest.json"),
                    serde_json::json!({
                        "schema_version": 1,
                        "mod_id": "quest_mod",
                        "name": "Quest Mod",
                        "version": format!("{schema}.0.0"),
                        "author": "Test",
                        "abi_version": format!("{}.{}", fablex_abi::FABLEX_ABI_MAJOR, fablex_abi::FABLEX_ABI_MINOR),
                        "cosave": { "schema": schema, "migrations": if schema == 4 {
                            serde_json::json!([{"from":3,"to":4,"ops":[{"op":"transform_number","key":"stage","scale":2}]}])
                        } else { serde_json::json!([]) } },
                        "tiers": { "scripts": ["scripts/main.lua"] }
                    })
                    .to_string(),
                )
                .unwrap();
            fs::write(
                    dir.join("scripts/main.lua"),
                    "LOADS = 0\nSAVES = 0\nSTAGE = ''\n\
                     function on_save() SAVES = SAVES + 1; fablex.cosave.set('stage', STAGE) end\n\
                     function on_load() LOADS = LOADS + 1; STAGE = fablex.cosave.get('stage') or '' end\n",
                )
                .unwrap();
        };

        let save = saves.join("hero.sav");
        fs::write(&save, b"save written with schema v3").unwrap();

        // 1. Save written by schema version 3.
        write_mod_with_schema(3);
        let _ = shutdown_runtime();
        bootstrap_runtime_with_dir(Some(&mods_dir)).unwrap();
        for _ in 0..crate::boot_state::BOOT_HEALTHY_FRAMES {
            tick_runtime(0.016);
        }
        let host = active_script_host().unwrap();
        host.exec_in_mod(
            "quest_mod",
            "set_v3",
            "STAGE = 'v3_endgame'; fablex.cosave.actor(77).set('mood', 'alert')",
        )
        .unwrap();
        let sidecar = notify_game_saved(&save).unwrap();
        let saved_store = fablex_sdk::CoSaveStore::load_from_file(&sidecar).unwrap();
        assert_eq!(saved_store.mod_schema_version("quest_mod"), Some(3));
        shutdown_runtime();

        // 2. Downgrade mod to schema version 2 and load the v3 save.
        write_mod_with_schema(2);
        bootstrap_runtime_with_dir(Some(&mods_dir)).unwrap();
        for _ in 0..crate::boot_state::BOOT_HEALTHY_FRAMES {
            tick_runtime(0.016);
        }
        let host = active_script_host().unwrap();
        notify_game_loaded(&save).unwrap();
        assert!(
            host.save_disabled_mods().contains("quest_mod"),
            "downgraded mod must be disabled for this save"
        );
        assert_eq!(
            host.eval_json_in_mod("quest_mod", "check", "return {LOADS, STAGE}")
                .unwrap(),
            serde_json::json!([0, ""]),
            "downgraded mod's on_load must not run"
        );
        let log = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
        assert!(log.contains("FX-E409"), "expected FX-E409 in log");

        assert_quest_save_protected(&host);

        // Keep the same VM and native host while switching A -> fresh B -> A.
        let fresh = saves.join("fresh.sav");
        fs::write(&fresh, b"fresh save without a sidecar").unwrap();
        notify_game_loaded(&fresh).unwrap();
        assert_quest_save_writable(&host);
        notify_game_loaded(&save).unwrap();
        assert_quest_save_protected(&host);
        assert_eq!(
            host.eval_json_in_mod("quest_mod", "loads", "return LOADS")
                .unwrap(),
            serde_json::json!(1),
            "only the fresh save should have run on_load"
        );

        // Saving again while downgraded must keep the v3 data parked and schema_version == 3.
        fs::write(&save, b"save written while v2 disabled").unwrap();
        let sidecar2 = notify_game_saved(&save).unwrap();
        assert_eq!(
            host.eval_json_in_mod("quest_mod", "saves", "return SAVES")
                .unwrap(),
            serde_json::json!(0),
            "downgraded mod's on_save must not run"
        );
        let parked_store = fablex_sdk::CoSaveStore::load_from_file(&sidecar2).unwrap();
        assert!(parked_store.is_mod_parked("quest_mod"));
        assert_eq!(parked_store.mod_schema_version("quest_mod"), Some(3));
        assert_eq!(
            parked_store
                .scoped("quest_mod")
                .unwrap()
                .actor(77)
                .unwrap()
                .get_json::<String>("mood")
                .unwrap()
                .as_deref(),
            Some("alert")
        );
        assert_eq!(
            parked_store
                .scoped("quest_mod")
                .unwrap()
                .get_json::<String>("stage")
                .unwrap()
                .as_deref(),
            Some("v3_endgame")
        );
        shutdown_runtime();

        // 3. Upgrade back to schema version 3: mod re-enables and reads its preserved data!
        write_mod_with_schema(3);
        bootstrap_runtime_with_dir(Some(&mods_dir)).unwrap();
        for _ in 0..crate::boot_state::BOOT_HEALTHY_FRAMES {
            tick_runtime(0.016);
        }
        let host = active_script_host().unwrap();
        notify_game_loaded(&save).unwrap();
        assert!(!host.save_disabled_mods().contains("quest_mod"));
        assert_eq!(
            host.eval_json_in_mod("quest_mod", "restored", "return {LOADS, STAGE}")
                .unwrap(),
            serde_json::json!([1, "v3_endgame"])
        );
        // The saved ledger still carries the parked bit until the next sweep.
        assert_quest_save_writable(&host);
        shutdown_runtime();

        // 4. The v4 migration expects a number but the saved stage is a string.
        write_mod_with_schema(4);
        bootstrap_runtime_with_dir(Some(&mods_dir)).unwrap();
        notify_game_loaded(&save).unwrap();
        assert_quest_save_protected(&active_script_host().unwrap());
        fs::write(&save, b"save after failed migration").unwrap();
        let sidecar = notify_game_saved(&save).unwrap();
        let after = fablex_sdk::CoSaveStore::load_from_file(&sidecar).unwrap();
        assert!(after.is_mod_parked("quest_mod"));
        assert_eq!(after.mod_schema_version("quest_mod"), Some(3));
        let data = after.scoped("quest_mod").unwrap();
        assert_eq!(
            data.get_json::<String>("stage").unwrap().as_deref(),
            Some("v3_endgame")
        );
        assert_eq!(
            data.actor(77)
                .unwrap()
                .get_json::<String>("mood")
                .unwrap()
                .as_deref(),
            Some("alert")
        );
        shutdown_runtime();
    }

    #[test]
    fn breadcrumb_arena_records_lua_pipeline_vfs_cosave_and_supervisor_sequence() {
        use fablex_bridge_api::breadcrumbs::{
            clear_global, install_global, Boundary, BreadcrumbBacking, BreadcrumbRegion,
        };
        use fablex_bridge_api::{HookContext, HookPoint, OverrideSource, VPath};
        use std::sync::Arc;

        run_isolated("stage_breadcrumb_arena", || {
            let region: Arc<BreadcrumbRegion> = Arc::new(BreadcrumbRegion::default());
            install_global(Arc::clone(&region) as Arc<dyn BreadcrumbBacking>);
            fablex_bridge_api::breadcrumbs::set_load_order(&["crumb_mod".to_owned()]);

            // 1. VFS serve point crumb attributed to `crumb_mod`.
            let tmp = tempdir().unwrap();
            let mod_asset = tmp.path().join("FableExtMods/crumb_mod/assets/sword.bxml");
            fs::create_dir_all(mod_asset.parent().unwrap()).unwrap();
            fs::write(&mod_asset, b"override").unwrap();
            let vfs = forzatech_bridge::VfsOverrideTable::new(None);
            vfs.mount(
                &VPath::new("data/sword.bxml").unwrap(),
                &OverrideSource::file_path(mod_asset),
            )
            .unwrap();
            assert!(vfs.resolve_open_path(r"C:\Game\data\sword.bxml").is_some());

            // 2. Pipeline handler crumb attributed to `crumb_mod`.
            let pipelines = fablex_scene::PipelineRegistry::new();
            pipelines.set_load_order(&["crumb_mod".to_owned()]);
            pipelines
                .register(
                    "crumb_mod",
                    "economy.price",
                    fablex_scene::PipelineCallback::Add(Arc::new(|_, _| Some(5.0))),
                )
                .unwrap();
            let out = pipelines.evaluate("economy.price", 10.0, &HookContext::new(HookPoint::Tick));
            assert_eq!(out.value, 15.0);

            // 3. Lua callback + co-save + supervisor suspension crumbs via ScriptHost.
            let bridge = Arc::new(fablex_bridge_api::MockEngineBridge::new());
            let host = fablex_script::ScriptHost::new(fablex_script::ScriptHostOptions {
                engine_bridge: bridge,
                multiplexer: Arc::new(fablex_scene::CallbackMultiplexer::new()),
                cosave: Arc::new(std::sync::Mutex::new(fablex_sdk::CoSaveStore::new())),
                config_override_dir: None,
            });
            host.set_supervisor_policy(fablex_script::SupervisorPolicy {
                window_frames: 600,
                strikes_to_suspend: 2,
                suspend_frames: 5,
                max_suspensions: 2,
                forgive_frames: 36_000,
            });
            host.load_inline_mod(
                "crumb_mod",
                "scripts/main.lua",
                "local n = 0\nfunction on_tick()\n  n = n + 1\n  fablex.cosave.set('n', n)\n  if n <= 2 then error('trip') end\nend\n",
                None,
                None,
            )
            .unwrap();
            let _ = host.run_frame(0.016);
            let _ = host.run_frame(0.016);

            let snap = region.arena.snapshot();
            clear_global();

            // Select this test thread's ring (which carries VfsServe) so unrelated parallel tests
            // that do not hold `with_stage_lock` cannot contaminate this thread's assertions.
            let own_ring = snap
                .iter()
                .find(|r| {
                    r.crumbs
                        .iter()
                        .any(|c| c.boundary == Boundary::VfsServe as u8)
                })
                .expect("expected test thread ring containing VfsServe crumb");
            let boundaries: Vec<u8> = own_ring.crumbs.iter().map(|c| c.boundary).collect();
            assert!(
                boundaries.contains(&(Boundary::VfsServe as u8)),
                "expected VfsServe crumb, saw {boundaries:?}"
            );
            assert!(
                boundaries.contains(&(Boundary::PipelineHandler as u8)),
                "expected PipelineHandler crumb, saw {boundaries:?}"
            );
            assert!(
                boundaries.contains(&(Boundary::LuaCallback as u8)),
                "expected LuaCallback crumb, saw {boundaries:?}"
            );
            assert!(
                boundaries.contains(&(Boundary::CoSave as u8)),
                "expected CoSave crumb, saw {boundaries:?}"
            );
            assert!(
                boundaries.contains(&(Boundary::Supervisor as u8)),
                "expected Supervisor crumb, saw {boundaries:?}"
            );
            assert!(
                own_ring.crumbs.iter().all(|c| c.mod_ix == 0),
                "every crumb in single-mod scenario must resolve to mod_ix 0"
            );
        });
    }

    #[test]
    fn crash_bundle_zip_includes_causal_json_when_provided() {
        let tmp = tempdir().unwrap();
        let shm = CrashSharedMemory::new_boxed();
        let mut bundle = shm.to_bundle_data();
        bundle.causal_json = Some(
            serde_json::json!({
                "schema": crate::causal::CAUSAL_SUMMARY_SCHEMA,
                "fault": {
                    "exception_code": "0xC0000005",
                    "address": "0x1000",
                    "module": "Fable.exe",
                    "thread_id": 1,
                    "frame": 10,
                    "t_us": 500
                },
                "suspects": [],
                "threads": [],
                "unslotted_threads": 0,
                "note": crate::causal::NO_SUSPECT_NOTE
            })
            .to_string(),
        );
        let zip_path = pack_crash_report_zip(tmp.path(), b"MDMP", &bundle).unwrap();
        let file = fs::File::open(&zip_path).unwrap();
        let mut archive = ZipArchive::new(file).unwrap();
        let mut causal_str = String::new();
        archive
            .by_name("causal.json")
            .unwrap()
            .read_to_string(&mut causal_str)
            .unwrap();
        let parsed: crate::causal::CausalSummary = serde_json::from_str(&causal_str).unwrap();
        assert_eq!(parsed.schema, crate::causal::CAUSAL_SUMMARY_SCHEMA);
        assert_eq!(parsed.note.as_deref(), Some(crate::causal::NO_SUSPECT_NOTE));
    }

    /// `#272`: queuing a save event and calling `ExitProcess` in the same frame applies
    /// `on_save`, writes the co-save, runs `on_shutdown`, and flushes `fablex.jsonl` on both
    /// runtimes without unloading native plugins or removing hooks.
    #[test]
    fn process_exit_applies_queued_save_on_both_runtimes() {
        use crate::lifecycle::{push_event, LifecycleEvent, LifecycleKind};

        for runtime_name in ["fablex", "sledgehammer"] {
            run_isolated(&format!("exit_save_{runtime_name}"), move || {
                let tmp = tempdir().unwrap();
                let mods_dir = tmp.path().join("FableExtMods");
                let saves_dir = tmp.path().join("Saves");
                fs::create_dir_all(mods_dir.join("_config")).unwrap();
                fs::create_dir_all(&saves_dir).unwrap();
                fs::write(
                    mods_dir.join("_config/fablex.toml"),
                    format!("[core]\nruntime = \"{runtime_name}\"\n[boot]\nstage1_fallback_seconds = 0\n"),
                )
                .unwrap();
                lua_mod(
                    &mods_dir,
                    "exit_saver",
                    "local saves = 0\n\
                     function on_save()\n\
                       saves = saves + 1\n\
                       fablex.cosave.set('saved_count', saves)\n\
                       fablex.log.info('EXIT_ON_SAVE_' .. tostring(saves))\n\
                     end\n\
                     function on_shutdown()\n\
                       fablex.log.info('EXIT_ON_SHUTDOWN')\n\
                     end\n",
                );

                let _ = shutdown_runtime();
                boot_stage0(Some(&mods_dir)).unwrap();
                forzatech_bridge::frame::on_present();
                assert_eq!(boot_stage(), BootStage::Running);

                let save_file = saves_dir.join("quit_slot.sav");
                fs::write(&save_file, b"GAME_SAVE_ON_QUIT").unwrap();
                push_event(LifecycleEvent {
                    kind: LifecycleKind::Saved,
                    path: Some(save_file.clone()),
                });

                // ExitProcess in the very same frame, before any subsequent tick runs.
                forzatech_bridge::frame::on_process_exit();
                assert_eq!(boot_stage(), BootStage::NotBooted);
                assert!(active_script_host().is_none());

                let sidecar = cosave_path_for_save(&save_file);
                assert!(
                    sidecar.is_file(),
                    "co-save must be written on same-frame save+exit ({runtime_name})"
                );
                let store = fablex_sdk::CoSaveStore::load_or_new(&sidecar).unwrap();
                assert_eq!(
                    store
                        .scoped("exit_saver")
                        .unwrap()
                        .get_json::<serde_json::Value>("saved_count")
                        .unwrap(),
                    Some(serde_json::json!(1)),
                    "on_save must have run once before process exit ({runtime_name})"
                );

                let log = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
                assert!(log.contains("FX-I006"), "missing FX-I006: {log}");
                assert!(log.contains("EXIT_ON_SAVE_1"), "missing on_save log: {log}");
                assert!(
                    !log.contains("EXIT_ON_SAVE_2"),
                    "on_save ran more than once: {log}"
                );
                assert!(
                    log.contains("EXIT_ON_SHUTDOWN"),
                    "missing on_shutdown log: {log}"
                );

                let _ = shutdown_runtime();
            });
        }
    }

    /// The game may close from any thread, also when nothing was saved. A plugin then hears of it
    /// and can still use the whole host API.
    #[test]
    fn a_plugin_hears_that_the_game_closes_from_another_thread() {
        use std::sync::{Arc, Mutex};

        run_isolated("exit_event", || {
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            fs::create_dir_all(mods_dir.join("_config")).unwrap();
            fs::write(
                mods_dir.join("_config/fablex.toml"),
                "[boot]\nstage1_fallback_seconds = 0\n",
            )
            .unwrap();
            lua_mod(&mods_dir, "closer", "fablex.cosave.set('n', 7)");
            let _ = shutdown_runtime();
            boot_stage0(Some(&mods_dir)).unwrap();
            forzatech_bridge::frame::on_present();

            let heard = Arc::new(Mutex::new(Vec::new()));
            let log = Arc::clone(&heard);
            runtime::with_native_api_for_test(|api| {
                let api = api.with_mod_id("closer").unwrap();
                let host = api.keep().unwrap();
                api.subscribe_event("fablex.game.closing", move |_, json| {
                    let saved = host.api().and_then(|api| api.cosave()?.get("n"));
                    log.lock()
                        .unwrap()
                        .push(format!("{json} {:?}", saved.unwrap()));
                })
                .unwrap();
            });
            let exit = || {
                std::thread::spawn(forzatech_bridge::frame::on_process_exit)
                    .join()
                    .unwrap();
            };
            exit();
            exit();
            let _ = shutdown_runtime();
            assert_eq!(
                *heard.lock().unwrap(),
                [format!("{{}} {:?}", Some(b"7".to_vec()))],
                "once"
            );
        });
    }

    /// `#268`: `fablex.log.info`, native `host->log`, and a post-boot timer Lua error (`FX-E401`)
    /// all land in `fablex.jsonl`, two launches rotate `fablex.prev.jsonl`, and heavy per-frame
    /// logging caps the in-memory console buffer at `MAX_CONSOLE_LOG_LINES`.
    #[test]
    fn mod_logs_post_boot_timer_error_rotation_and_console_cap() {
        run_isolated("issue268_logging", || {
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            fs::create_dir_all(mods_dir.join("_config")).unwrap();
            fs::write(
                mods_dir.join("_config/fablex.toml"),
                "[boot]\nstage1_fallback_seconds = 0\n",
            )
            .unwrap();
            lua_mod(
                &mods_dir,
                "chatty_mod",
                "function on_init()\n\
                   fablex.log.info('HELLO_FROM_LUA_BOOT')\n\
                   fablex.after(10.0, function()\n\
                     error('LATE_TIMER_BOOM')\n\
                   end)\n\
                 end\n",
            );

            let _ = shutdown_runtime();
            boot_stage0(Some(&mods_dir)).unwrap();
            forzatech_bridge::frame::on_present();

            // Simulate a native plugin calling `host->log`.
            crate::runtime_log::enqueue_mod_log(
                "native",
                "native_sample",
                "info",
                "HELLO_FROM_NATIVE_PLUGIN",
            );

            // Advance past 10 seconds so the post-boot timer fires and raises a Lua error.
            for _ in 0..12 {
                assert_eq!(tick_runtime(1.0), fablex_abi::FablexStatus::Ok);
            }
            crate::runtime_log::flush_active();

            let log1 = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
            assert!(
                log1.contains("HELLO_FROM_LUA_BOOT") && log1.contains("chatty_mod"),
                "Lua fablex.log.info missing from fablex.jsonl: {log1}"
            );
            assert!(
                log1.contains("HELLO_FROM_NATIVE_PLUGIN") && log1.contains("native_sample"),
                "Native host->log missing from fablex.jsonl: {log1}"
            );
            assert!(
                log1.contains("FX-E401") && log1.contains("LATE_TIMER_BOOM"),
                "Post-boot timer Lua error missing FX-E401 in fablex.jsonl: {log1}"
            );

            // Second launch rotates session 1's log to `fablex.prev.jsonl`.
            let _ = shutdown_runtime();
            boot_stage0(Some(&mods_dir)).unwrap();
            forzatech_bridge::frame::on_present();
            crate::runtime_log::flush_active();

            let prev =
                fs::read_to_string(mods_dir.join("_runtime/logs/fablex.prev.jsonl")).unwrap();
            assert!(
                prev.contains("HELLO_FROM_LUA_BOOT"),
                "previous session log must be preserved in fablex.prev.jsonl"
            );
            let _ = shutdown_runtime();
        });

        // One minute of per-frame logging (60 fps * 60s * 2 lines = 7,200 lines > 4,096 cap)
        // must keep the in-memory console buffer bounded at `MAX_CONSOLE_LOG_LINES`.
        let bridge = std::sync::Arc::new(fablex_bridge_api::MockEngineBridge::new());
        let host = fablex_script::ScriptHost::new(fablex_script::ScriptHostOptions {
            engine_bridge: bridge,
            multiplexer: std::sync::Arc::new(fablex_scene::CallbackMultiplexer::new()),
            cosave: std::sync::Arc::new(std::sync::Mutex::new(fablex_sdk::CoSaveStore::new())),
            config_override_dir: None,
        });
        host.set_frame_settings(fablex_script::FrameSettings {
            budget: std::time::Duration::ZERO,
            slow_mod: std::time::Duration::ZERO,
            throttle_slow_mods: false,
        });
        host.load_inline_mod(
            "spammer",
            "scripts/main.lua",
            "local n = 0\n\
             function on_tick()\n\
               n = n + 1\n\
               fablex.log.info('frame_' .. n .. '_a')\n\
               fablex.log.info('frame_' .. n .. '_b')\n\
             end\n",
            None,
            None,
        )
        .unwrap();
        let mut cursor = 0u64;
        let mut total_seen = 0usize;
        for _ in 0..3_600 {
            let _ = host.run_frame(1.0 / 60.0);
            let (batch, next) = host.logs_since(cursor);
            total_seen += batch.len();
            cursor = next;
        }
        assert_eq!(total_seen, 7_200);
        assert_eq!(host.logs().len(), fablex_script::MAX_CONSOLE_LOG_LINES);
        assert_eq!(
            host.logs().last().map(|l| l.message.as_str()),
            Some("frame_3600_b")
        );
    }

    /// A misspelled setting is reported and the rest of the file counts, the newer of two copies
    /// runs, and `last_boot.json` says in words why a mod is off.
    #[test]
    fn typos_copies_and_conflicts_are_reported_at_start() {
        run_isolated("typos_copies_conflicts", || {
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            fs::create_dir_all(mods_dir.join("_config")).unwrap();
            fs::write(
                mods_dir.join("_config/fablex.toml"),
                "[boot]\nstage1_fallback_seconds = 0\nsafe_mod = \"no_mods\"\n",
            )
            .unwrap();
            for (folder, id, version, extra) in [
                ("swords-1.0", "swords", "1.0.0", ""),
                ("swords-2.0", "swords", "2.0.0", ""),
                (
                    "zweihander",
                    "zweihander",
                    "1.0.0",
                    r#","conflicts":{"swords":"*"}"#,
                ),
            ] {
                let dir = mods_dir.join(folder);
                fs::create_dir_all(dir.join("scripts")).unwrap();
                fs::write(
                    dir.join("manifest.json"),
                    format!(
                        r#"{{"schema_version":1,"mod_id":"{id}","name":"{id}","version":"{version}"{extra}}}"#
                    ),
                )
                .unwrap();
                fs::write(
                    dir.join("scripts/init.lua"),
                    format!("function on_init() fablex.log.info('RUNS {folder}') end\n"),
                )
                .unwrap();
            }

            let _ = shutdown_runtime();
            boot_stage0(Some(&mods_dir)).unwrap();
            forzatech_bridge::frame::on_present();
            let last = crate::boot_state::read_last_boot(&mods_dir).unwrap();
            assert_eq!(last.loaded_mods, ["swords"]);
            assert_eq!(last.disabled_mods["zweihander"], ["FX-E209"]);
            assert!(last.disabled_reasons["zweihander"].contains("swords"));

            let _ = shutdown_runtime();
            let log = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
            assert!(log.contains("RUNS swords-2.0"), "{log}");
            assert!(!log.contains("RUNS swords-1.0"), "{log}");
            assert!(
                log.contains(
                    "line 3: unknown setting [boot] safe_mod, did you mean [boot] safe_mode?"
                ),
                "{log}"
            );
        });
    }

    /// `#276` & `#277`: `[boot] safe_mode = "no_mods"` and one-shot `_config/safe_mode_once`
    /// start FableExt with zero mods loaded, log `FX-W081`, and write `last_boot.json`.
    #[test]
    fn boot_safe_mode_and_one_shot_marker_load_zero_mods() {
        run_isolated("issue277_safe_mode", || {
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            fs::create_dir_all(mods_dir.join("_config")).unwrap();
            fs::write(
                mods_dir.join("_config/fablex.toml"),
                "[boot]\nstage1_fallback_seconds = 0\nsafe_mode = \"no_mods\"\n",
            )
            .unwrap();
            lua_mod(
                &mods_dir,
                "blocked_by_safe_mode",
                "function on_init() fablex.log.info('SHOULD_NOT_RUN') end\n",
            );

            let _ = shutdown_runtime();
            boot_stage0(Some(&mods_dir)).unwrap();
            forzatech_bridge::frame::on_present();
            assert_eq!(boot_stage(), BootStage::Running);

            let last =
                crate::boot_state::read_last_boot(&mods_dir).expect("last_boot.json written");
            assert_eq!(last.safe_mode, "no_mods");
            assert!(last.loaded_mods.is_empty());
            assert!(!last.boot_loop_guarded);
            assert!(last.ts_unix > 0);

            let log = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
            assert!(log.contains("FX-W081"), "missing FX-W081: {log}");
            assert!(
                !log.contains("SHOULD_NOT_RUN"),
                "mod must not run in safe_mode: {log}"
            );

            // Now remove `[boot] safe_mode` from fablex.toml and use the one-shot marker instead.
            let _ = shutdown_runtime();
            fs::write(
                mods_dir.join("_config/fablex.toml"),
                "[boot]\nstage1_fallback_seconds = 0\n",
            )
            .unwrap();
            fs::write(
                mods_dir
                    .join("_config")
                    .join(crate::boot::SAFE_MODE_ONCE_FILE),
                "no_mods\n",
            )
            .unwrap();

            boot_stage0(Some(&mods_dir)).unwrap();
            forzatech_bridge::frame::on_present();
            assert!(
                !mods_dir
                    .join("_config")
                    .join(crate::boot::SAFE_MODE_ONCE_FILE)
                    .exists(),
                "one-shot marker must be consumed on first launch"
            );
            let last_once = crate::boot_state::read_last_boot(&mods_dir).unwrap();
            assert_eq!(last_once.safe_mode, "no_mods");
            assert!(last_once.loaded_mods.is_empty());

            // Following launch has no marker and loads the mod normally!
            let _ = shutdown_runtime();
            boot_stage0(Some(&mods_dir)).unwrap();
            forzatech_bridge::frame::on_present();
            let last_normal = crate::boot_state::read_last_boot(&mods_dir).unwrap();
            assert_eq!(last_normal.safe_mode, "off");
            assert_eq!(last_normal.loaded_mods, vec!["blocked_by_safe_mode"]);
            let _ = shutdown_runtime();
        });
    }

    /// `[dev] live_link` opens the game for the author's tools, and nothing else does.
    #[test]
    fn the_live_link_is_off_unless_asked_for() {
        run_isolated("live_link_boot", || {
            use fablex_scene::live_link::{LiveClient, LiveInfo};
            for runtime in ["fablex", "sledgehammer"] {
                let tmp = tempdir().unwrap();
                let mods_dir = tmp.path().join("FableExtMods");
                fs::create_dir_all(mods_dir.join("_config")).unwrap();
                lua_mod(&mods_dir, "hero", "health = 80");
                let boot = |more: &str| {
                    let _ = shutdown_runtime();
                    let text = format!(
                        "[core]\nruntime = \"{runtime}\"\n[boot]\nstage1_fallback_seconds = 0\n{more}"
                    );
                    fs::write(mods_dir.join("_config/fablex.toml"), text).unwrap();
                    boot_stage0(Some(&mods_dir)).unwrap();
                    forzatech_bridge::frame::on_present();
                };
                boot("");
                assert!(LiveInfo::load(&mods_dir).is_none(), "{runtime}");
                boot("[dev]\nlive_link = true\n");
                let tool = std::thread::spawn({
                    let mods_dir = mods_dir.clone();
                    move || {
                        let mut game = LiveClient::connect(&mods_dir).unwrap();
                        game.request(
                            serde_json::json!({"op": "lua", "mod": "hero", "code": "health"}),
                        )
                    }
                });
                while !tool.is_finished() {
                    forzatech_bridge::frame::on_present();
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                assert_eq!(tool.join().unwrap(), Ok(serde_json::json!(80)), "{runtime}");
                let _ = shutdown_runtime();
                assert!(LiveInfo::load(&mods_dir).is_none(), "{runtime}");
            }
        });
    }

    /// A native plugin whose code crashed the game is off at the next start (`FX-W432`), with the
    /// mods that need it. Switching it on again gives it another try.
    #[test]
    fn a_plugin_that_crashed_the_game_is_left_out() {
        run_isolated("plugin_crash_left_out", || {
            use std::io::Write as _;
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            fs::create_dir_all(mods_dir.join("_config")).unwrap();
            fs::write(
                mods_dir.join("_config/fablex.toml"),
                "[boot]\nstage1_fallback_seconds = 0\n",
            )
            .unwrap();
            let manifest = |id: &str, more: serde_json::Value| {
                let mut m = serde_json::json!({
                    "schema_version": 1, "mod_id": id, "name": id, "version": "1.0.0",
                    "abi_version": format!("{}.{}", fablex_abi::FABLEX_ABI_MAJOR, fablex_abi::FABLEX_ABI_MINOR),
                });
                m.as_object_mut()
                    .unwrap()
                    .extend(more.as_object().unwrap().clone());
                fs::create_dir_all(mods_dir.join(id).join("plugins")).unwrap();
                fs::create_dir_all(mods_dir.join(id).join("scripts")).unwrap();
                fs::write(mods_dir.join(id).join("scripts/main.lua"), "").unwrap();
                fs::write(mods_dir.join(id).join("manifest.json"), m.to_string()).unwrap();
            };
            manifest(
                "crasher",
                serde_json::json!({"tiers": {"plugins": ["plugins/crasher.dll"]}}),
            );
            manifest(
                "needs_it",
                serde_json::json!({"tiers": {"scripts": ["scripts/main.lua"]}, "dependencies": {"crasher": ">=1.0.0"}}),
            );
            manifest(
                "other",
                serde_json::json!({"tiers": {"scripts": ["scripts/main.lua"]}}),
            );
            fs::write(mods_dir.join("crasher/plugins/crasher.dll"), b"not-a-pe").unwrap();
            let boot = || {
                let _ = shutdown_runtime();
                boot_stage0(Some(&mods_dir)).unwrap();
                for _ in 0..crate::boot_state::BOOT_HEALTHY_FRAMES {
                    forzatech_bridge::frame::on_present();
                }
                crate::boot_state::read_last_boot(&mods_dir).unwrap()
            };

            // The file is no real DLL, so an attempt to load it shows as FX-E406.
            assert_eq!(boot().disabled_mods["crasher"], ["FX-E406"]);
            let reports = mods_dir.join("_runtime/crash_reports");
            fs::create_dir_all(&reports).unwrap();
            let mut zip =
                zip::ZipWriter::new(fs::File::create(reports.join("crash_report_1.zip")).unwrap());
            zip.start_file("attribution.json", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(br#"{"code":"FX-E405","owner":"crasher","site":"on_tick"}"#)
                .unwrap();
            zip.finish().unwrap();

            let off = boot();
            assert_eq!(off.disabled_mods["crasher"], ["FX-W432"]);
            assert_eq!(off.disabled_mods["needs_it"], ["FX-E102"]);
            assert_eq!(off.loaded_mods, ["other"]);
            assert!(off.disabled_reasons["crasher"].contains("on_tick"));

            use fablex_scene::plugin_crashes::PluginCrashes;
            assert!(PluginCrashes::forgive(&mods_dir, "crasher").unwrap());
            assert_eq!(boot().disabled_mods["crasher"], ["FX-E406"]);
            let _ = shutdown_runtime();
        });
    }

    /// `#277`: after two unfinished starts (never completing frame 1), the third start trips
    /// the boot-loop guard (`FX-W080`, `boot_loop_guarded = true`, `safe_mode = "no_native"`),
    /// skips native plugins while keeping Lua mods alive, and one healthy frame clears the guard.
    #[test]
    fn boot_loop_guard_trips_after_two_unfinished_starts_and_clears() {
        run_isolated("issue277_boot_loop_guard", || {
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            fs::create_dir_all(mods_dir.join("_config")).unwrap();
            fs::write(
                mods_dir.join("_config/fablex.toml"),
                "[boot]\nstage1_fallback_seconds = 0\n",
            )
            .unwrap();
            // Create a mod declaring a missing native DLL + a Lua script.
            let mod_dir = mods_dir.join("native_and_lua");
            fs::create_dir_all(mod_dir.join("scripts")).unwrap();
            fs::create_dir_all(mod_dir.join("plugins")).unwrap();
            fs::write(
                mod_dir.join("manifest.json"),
                serde_json::json!({
                    "schema_version": 1,
                    "mod_id": "native_and_lua",
                    "name": "Native And Lua",
                    "version": "1.0.0",
                    "abi_version": format!("{}.{}", fablex_abi::FABLEX_ABI_MAJOR, fablex_abi::FABLEX_ABI_MINOR),
                    "tiers": {
                        "scripts": ["scripts/main.lua"],
                        "plugins": ["plugins/nonexistent_guard_test.dll"]
                    }
                })
                .to_string(),
            )
            .unwrap();
            fs::write(
                mod_dir.join("scripts/main.lua"),
                "function on_init() fablex.log.info('LUA_ALIVE_UNDER_GUARD') end\n",
            )
            .unwrap();
            fs::write(
                mod_dir.join("plugins/nonexistent_guard_test.dll"),
                b"not-a-pe",
            )
            .unwrap();

            let _ = shutdown_runtime();
            // Two starts that enter Stage 0 and die before frame 1 finishes.
            boot_stage0(Some(&mods_dir)).unwrap();
            let _ = shutdown_runtime();
            boot_stage0(Some(&mods_dir)).unwrap();
            let _ = shutdown_runtime();

            let state_before = crate::boot_state::read_boot_state(&mods_dir).unwrap();
            assert_eq!(state_before.unfinished_starts, 2);

            // Start 3: boot-loop guard activates (`no_native`), skips the broken native plugin.
            boot_stage0(Some(&mods_dir)).unwrap();
            forzatech_bridge::frame::on_present();
            assert_eq!(boot_stage(), BootStage::Running);

            let last = crate::boot_state::read_last_boot(&mods_dir).unwrap();
            assert!(last.boot_loop_guarded);
            assert_eq!(last.safe_mode, "no_native");
            assert_eq!(last.boot_loop_unfinished_starts, 2);
            assert_eq!(crate::player_message::take_waiting(), [""; 0]);

            let log = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
            assert!(log.contains("FX-W080"), "missing FX-W080: {log}");
            assert!(
                log.contains("LUA_ALIVE_UNDER_GUARD"),
                "Lua mod must still load under no_native guard: {log}"
            );

            // One single frame is not enough yet (requires BOOT_HEALTHY_FRAMES).
            let state_mid = crate::boot_state::read_boot_state(&mods_dir).unwrap();
            assert_eq!(state_mid.unfinished_starts, 3);

            // If it dies after 1 frame, Start 4 escalates to `no_mods` rescue mode.
            let _ = shutdown_runtime();
            boot_stage0(Some(&mods_dir)).unwrap();
            forzatech_bridge::frame::on_present();
            let last_escalated = crate::boot_state::read_last_boot(&mods_dir).unwrap();
            assert!(last_escalated.boot_loop_guarded);
            assert_eq!(last_escalated.safe_mode, "no_mods");
            assert_eq!(last_escalated.boot_loop_unfinished_starts, 3);
            // `#393`: the overlay may be what stops the game, so it stays off too, and the
            // player reads about it in a Windows message.
            let log = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
            assert!(log.contains("FX-E310"), "{log}");
            assert!(!log.contains("FX-I050"), "{log}");
            let messages = crate::player_message::take_waiting();
            assert!(
                matches!(messages.as_slice(), [m] if m.contains("without your mods")),
                "{messages:?}"
            );
            let _ = shutdown_runtime();

            // Clean shutdown after a guarded `no_mods` rescue clears the counter; verify
            // reaching BOOT_HEALTHY_FRAMES in a normal/no_native session clears the guard.
            boot_stage0(Some(&mods_dir)).unwrap();
            let _ = shutdown_runtime();
            boot_stage0(Some(&mods_dir)).unwrap();
            let _ = shutdown_runtime();
            boot_stage0(Some(&mods_dir)).unwrap();
            for _ in 0..crate::boot_state::BOOT_HEALTHY_FRAMES {
                forzatech_bridge::frame::on_present();
            }
            let state_after = crate::boot_state::read_boot_state(&mods_dir).unwrap();
            assert_eq!(state_after.unfinished_starts, 0);
            assert!(!state_after.guard_active);
            let _ = shutdown_runtime();
        });
    }

    /// `#276`: crash bundles carry `proxy_boot.txt` and `last_boot.json` when present.
    #[test]
    fn crash_bundle_zip_includes_proxy_boot_and_last_boot() {
        let tmp = tempdir().unwrap();
        let shm = CrashSharedMemory::new_boxed();
        let mut bundle = shm.to_bundle_data();
        bundle.proxy_boot_txt = Some(
            "ts_unix=1765980000 boot_path=iat load_err=0 bootstrap_found=1 bootstrap_rc=0 core_path=C:\\Game\\fablex_core.dll\n"
                .to_owned(),
        );
        bundle.last_boot_json = Some("{\"schema\":\"fablex.last-boot/1\"}\n".to_owned());

        let zip_path = pack_crash_report_zip(tmp.path(), b"MDMP", &bundle).unwrap();
        let file = fs::File::open(&zip_path).unwrap();
        let mut archive = ZipArchive::new(file).unwrap();
        let mut proxy_text = String::new();
        archive
            .by_name("proxy_boot.txt")
            .unwrap()
            .read_to_string(&mut proxy_text)
            .unwrap();
        assert!(proxy_text.contains("bootstrap_rc=0"));
        let mut last_boot_text = String::new();
        archive
            .by_name("last_boot.json")
            .unwrap()
            .read_to_string(&mut last_boot_text)
            .unwrap();
        assert!(last_boot_text.contains("fablex.last-boot/1"));
    }

    /// `#291`: every start-up step has one line, the main steps add up to the total, and a slow
    /// native plugin shows in `perf` and gets `FX-W413` while it keeps running every frame.
    #[test]
    #[allow(unsafe_code)]
    fn startup_steps_and_a_slow_native_plugin_are_timed() {
        use std::ffi::c_void;
        use std::sync::atomic::{AtomicU32, Ordering};

        static TICKS: AtomicU32 = AtomicU32::new(0);
        unsafe extern "C" fn slow_tick(_ctx: *mut c_void, _dt: f32) -> fablex_abi::FablexStatus {
            TICKS.fetch_add(1, Ordering::Relaxed);
            std::thread::sleep(std::time::Duration::from_millis(3));
            fablex_abi::FablexStatus::Ok
        }

        run_isolated("startup_and_native_timing", || {
            let tmp = tempdir().unwrap();
            let mods_dir = tmp.path().join("FableExtMods");
            fs::create_dir_all(mods_dir.join("_config")).unwrap();
            fs::write(
                mods_dir.join("_config/fablex.toml"),
                "[boot]\nstage1_fallback_seconds = 0\n",
            )
            .unwrap();
            let mod_dir = mods_dir.join("hello_mod");
            fs::create_dir_all(mod_dir.join("scripts")).unwrap();
            fs::write(
                mod_dir.join("manifest.json"),
                serde_json::json!({
                    "schema_version": 1, "mod_id": "hello_mod", "name": "Hello",
                    "version": "1.0.0", "author": "Test", "abi_version": "0.3",
                    "tiers": { "scripts": ["scripts/init.lua"] }
                })
                .to_string(),
            )
            .unwrap();
            fs::write(mod_dir.join("scripts/init.lua"), "fablex.log.info('hi')\n").unwrap();

            let _ = shutdown_runtime();
            boot_stage0(Some(&mods_dir)).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(50));
            boot_stage1().unwrap();
            let mut vtable = fablex_abi::FablexPluginVTable::empty();
            vtable.on_tick = Some(slow_tick);
            runtime::add_native_plugin_for_test("slow_native", vtable);
            for _ in 0..140 {
                tick_runtime(1.0 / 60.0);
            }
            crate::console_window::queue_submit("perf");
            tick_runtime(1.0 / 60.0);
            let perf = crate::console_window::snapshot_text();
            shutdown_runtime();

            let log = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
            let lines: Vec<serde_json::Value> = log
                .lines()
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect();
            let step = |name: &str| {
                let found: Vec<f64> = lines
                    .iter()
                    .filter(|v| v["step"] == name)
                    .map(|v| v["ms"].as_f64().unwrap())
                    .collect();
                assert_eq!(found.len(), 1, "{name}:\n{log}");
                found[0]
            };
            for name in [
                "Stage 0: setup",
                "Stage 0: preflight",
                "Stage 0: addressing",
                "Stage 0: VFS & cache",
                "Stage 0: lifecycle",
                "Stage 1: native plugins",
                "Stage 1: Lua VMs",
                "Stage 1: on_init",
                "Lua scripts",
            ] {
                step(name);
            }
            // Only Windows says when the process started; this test's start is much later.
            #[cfg(not(windows))]
            {
                let waited = step("Waiting for the first frame");
                assert!(waited >= 50.0, "{waited}");
                let sum = step("Stage 0: total")
                    + waited
                    + step("Stage 1: ready")
                    + step("Stage 1: on_init");
                let total = step("Total to the first frame");
                assert!(sum <= total && total - sum < 500.0, "{sum} of {total}");
            }

            assert_eq!(TICKS.load(Ordering::Relaxed), 141, "never throttled");
            let slow: Vec<_> = lines.iter().filter(|v| v["code"] == "FX-W413").collect();
            assert_eq!(slow.len(), 1, "{log}");
            assert_eq!(slow[0]["mod_id"], "slow_native");
            assert!(slow[0]["avg_ms"].as_f64().unwrap() >= 3.0);
            let row = perf
                .iter()
                .find(|l| l.contains("slow_native"))
                .unwrap_or_else(|| panic!("{perf:?}"));
            assert!(row.contains("ms in on_tick"), "{row}");
        });
    }
}
