//! A recovery boot does not mean that the player uninstalled every mod.
use super::*;
use std::path::Path;

fn boot(mods: &Path, core: &str, mode: &str, config: &str) {
    let _ = shutdown_runtime();
    fs::create_dir_all(mods.join("_config")).unwrap();
    let safe_mode = if mode == "once" {
        fs::write(
            mods.join("_config").join(crate::boot::SAFE_MODE_ONCE_FILE),
            "no_mods\n",
        )
        .unwrap();
        "off"
    } else {
        mode
    };
    let saves = mods.parent().unwrap().join("slots");
    fs::create_dir_all(&saves).unwrap();
    fs::write(
        mods.join("_config/fablex.toml"),
        format!("[core]\nruntime = '{core}'\n[boot]\nstage1_fallback_seconds = 0\nsafe_mode = '{safe_mode}'\n[lifecycle]\nsave_dir = '{}'\n{config}\n",saves.display()),
    ).unwrap();
    let _ = forzatech_bridge::build_id::probe_current_process(Some(
        &mods.join("_runtime").join("cache"),
    ));
    bootstrap_runtime_with_dir(Some(mods)).unwrap();
    if mode == "off" {
        // Completed healthy frames distinguish a clean launch from a boot loop.
        for _ in 0..crate::boot_state::BOOT_HEALTHY_FRAMES {
            tick();
        }
    }
    let record = crate::boot_state::read_last_boot(mods).unwrap();
    assert_eq!(
        record.safe_mode,
        if mode == "once" { "no_mods" } else { mode }
    );
    assert_eq!(
        record.loaded_mods.iter().any(|id| id == "keeper"),
        mode == "off"
    );
}

fn install(mods: &Path) {
    lua_mod(mods, "keeper", "function on_load() end");
    write_manifest(
        &mods.join("keeper"),
        "keeper",
        serde_json::json!({
            "tiers":{"scripts":["scripts/main.lua"]},"cosave":{"schema":3,"migrations":[]}
        }),
    );
}

fn seed(slot: &Path, large: bool) -> PathBuf {
    fs::create_dir_all(slot.parent().unwrap()).unwrap();
    fs::write(slot, b"before").unwrap();
    let mut store = CoSaveStore::new();
    store.set_save_hash(Some(fablex_sdk::hash_file_sha256(slot).unwrap()));
    store.set_written_unix_ms(fablex_sdk::unix_now_ms());
    store.set_mod_schema_version("keeper", 3).unwrap();
    let mut view = store.scoped_mut("keeper").unwrap();
    view.set("slot", b"original".to_vec()).unwrap();
    view.actor(77)
        .unwrap()
        .set("slot", b"actor".to_vec())
        .unwrap();
    if large {
        // Include keys and actor data. Neither value exceeds the single-value ceiling.
        view.set("first", vec![0x35u8; 8 * 1024 * 1024]).unwrap();
        view.set("second", Vec::<u8>::new()).unwrap();
        let total = BootConfig::default().cosave_parked_bytes_max + 1;
        let remaining = total - store.mod_total_bytes("keeper");
        store
            .scoped_mut("keeper")
            .unwrap()
            .set("second", vec![0xacu8; remaining])
            .unwrap();
        assert_eq!(store.mod_total_bytes("keeper"), 16 * 1024 * 1024 + 1);
    }
    let sidecar = cosave_path_for_save(slot);
    store.save_to_file(&sidecar).unwrap();
    sidecar
}

fn assert_original() {
    let host = active_script_host().unwrap();
    let shared = host.cosave();
    let store = shared.lock().unwrap();
    let view = store.scoped("keeper").unwrap();
    assert_eq!(view.get("slot").unwrap().unwrap(), b"original");
    assert_eq!(
        view.actor(77).unwrap().get("slot").unwrap().unwrap(),
        b"actor"
    );
    assert_eq!(store.mod_schema_version("keeper"), Some(3));
}

#[test]
fn no_mods_preserves_the_installed_mod_even_over_the_parking_limit() {
    run_isolated("recover_retention", || {
        for core in ["fablex", "sledgehammer"] {
            for mode in ["once", "no_mods"] {
                for limits in ["", "[cosave]\norphan_keep_saves = 0\nparked_bytes_max = 1"] {
                    let tmp = tempdir().unwrap();
                    let mods = tmp.path().join("FableExtMods");
                    let slot = tmp.path().join("slots/hero.sav");
                    install(&mods);
                    let sidecar = seed(&slot, limits.is_empty());
                    let original = fs::read(&sidecar).unwrap();
                    boot(&mods, core, mode, limits);
                    let inventory = Arc::new(Inventory::default());
                    let item = PersistedModItem {
                        id: "keeper:token".into(),
                        count: 5,
                    };
                    *inventory.0.lock().unwrap() = vec![item.clone()];
                    runtime::lock_runtime().as_mut().unwrap().test_persistence =
                        Some(inventory.clone());
                    assert!(!fablex_bridge_api::level0_save_observer().is_enabled());
                    notify_game_loaded(&slot).unwrap();
                    assert!(notify_game_saving(&slot).unwrap_err().contains("no_mods"));
                    assert_eq!(
                        inventory.list_mod_content().unwrap(),
                        std::slice::from_ref(&item)
                    );
                    fs::write(&slot, b"saved during recovery").unwrap();
                    assert!(notify_game_saved(&slot).unwrap_err().contains("no_mods"));
                    for kind in [
                        LifecycleKind::Loaded,
                        LifecycleKind::WorldLoaded,
                        LifecycleKind::Saved,
                    ] {
                        push_event(LifecycleEvent {
                            kind,
                            path: Some(slot.clone()),
                        });
                    }
                    tick();
                    assert_eq!(reconcile_pending_cosaves(), 0);
                    assert_eq!(inventory.list_mod_content().unwrap(), [item]);
                    assert_eq!(fs::read(&sidecar).unwrap(), original);
                    assert!(!pending_cosave_path_for_save(&slot).exists());
                    let fresh = slot.with_file_name("fresh.sav");
                    fs::write(&fresh, b"new slot").unwrap();
                    push_event(LifecycleEvent {
                        kind: LifecycleKind::Saved,
                        path: Some(fresh.clone()),
                    });
                    if mode == "once" {
                        assert!(runtime::process_exit_locked());
                    }
                    shutdown_runtime();
                    let log = fs::read_to_string(mods.join("_runtime/logs/fablex.jsonl")).unwrap();
                    assert!(log.contains("FX-W081") && log.contains("FX-I004"));
                    boot(&mods, core, "off", "");
                    tick();
                    assert!(!cosave_path_for_save(&fresh).exists());
                    notify_game_loaded(&slot).unwrap();
                    assert_eq!(
                        active_script_host().unwrap().cosave_pairing(),
                        fablex_sdk::PairingState::Stale
                    );
                    assert_original();
                    assert_eq!(fs::read(&sidecar).unwrap(), original);
                    shutdown_runtime();
                }
            }
        }
    });
}

#[test]
fn recovery_quarantines_no_files_and_never_adopts_an_earlier_pending_save() {
    run_isolated("recover_pending", || {
        for core in ["fablex", "sledgehammer"] {
            let tmp = tempdir().unwrap();
            let mods = tmp.path().join("FableExtMods");
            let slot = tmp.path().join("slots/hero.sav");
            install(&mods);
            let sidecar = seed(&slot, false);
            let original = fs::read(&sidecar).unwrap();
            boot(&mods, core, "off", "");
            notify_game_loaded(&slot).unwrap();
            let pending = notify_game_saving(&slot).unwrap();
            let snapshot = fs::read(&pending).unwrap();
            shutdown_runtime();
            let broken = slot.with_file_name("broken.sav");
            fs::write(&broken, b"broken").unwrap();
            let unread = cosave_path_for_save(&broken);
            fs::write(&unread, b"not a co-save").unwrap();
            let backup = unread.with_extension("fablex.corrupt");
            fs::write(&backup, b"previous backup").unwrap();
            fs::create_dir(mods.join("_runtime/recovery_boundary.json.tmp")).unwrap();
            boot(&mods, core, "once", "");
            notify_game_loaded(&broken).unwrap();
            fs::write(&slot, b"changed in no_mods").unwrap();
            // Model a corrected clock: the old snapshot now appears to be
            // one second newer than the start of recovery.
            let written = CoSaveStore::read_header_from_file(&pending)
                .unwrap()
                .written_unix_ms;
            fs::write(
                mods.join("_runtime/recovery_boundary.json"),
                serde_json::json!({"cutoff_ms": written - 1000, "recovery_open": true}).to_string(),
            )
            .unwrap();
            crate::lifecycle::queue_failed_save_for_test(slot.clone());
            push_event(LifecycleEvent {
                kind: LifecycleKind::Saved,
                path: None,
            });
            tick();
            assert_eq!(reconcile_pending_cosaves(), 0);
            assert_eq!(fs::read(&unread).unwrap(), b"not a co-save");
            assert_eq!(fs::read(&backup).unwrap(), b"previous backup");
            assert_eq!(fs::read(&pending).unwrap(), snapshot);
            for _ in 0..2 {
                boot(&mods, core, "off", "");
                assert!(notify_game_saved(&slot).is_err());
                notify_game_loaded(&slot).unwrap();
                assert_eq!(
                    active_script_host().unwrap().cosave_pairing(),
                    fablex_sdk::PairingState::Stale
                );
                assert_eq!(fs::read(&pending).unwrap(), snapshot);
                assert_eq!(fs::read(&sidecar).unwrap(), original);
            }
            // The next save archives the old snapshot and goes on.
            notify_game_saving(&slot).unwrap();
            let archived = pending.with_extension("pending.unread");
            assert_eq!(fs::read(&archived).unwrap(), snapshot);
            fs::write(&slot, b"new normal save").unwrap();
            notify_game_saved(&slot).unwrap();
            assert!(!pending.exists());
            notify_game_saving(&slot).unwrap();
            fs::write(&pending, &snapshot).unwrap();
            notify_game_saving(&slot).unwrap();
            assert_ne!(fs::read(&pending).unwrap(), snapshot);
            assert_eq!(fs::read(&archived).unwrap(), snapshot);
            shutdown_runtime();
        }
    });
}

#[test]
fn start_empty_preserves_the_pre_recovery_sidecar_before_a_new_write() {
    run_isolated("recover_fresh", || {
        for core in ["fablex", "sledgehammer"] {
            let tmp = tempdir().unwrap();
            let mods = tmp.path().join("FableExtMods");
            let slot = tmp.path().join("slots/hero.sav");
            install(&mods);
            let sidecar = seed(&slot, false);
            let original = fs::read(&sidecar).unwrap();
            let healthy = slot.with_file_name("healthy.sav");
            let healthy_sidecar = seed(&healthy, false);
            fs::write(&healthy, b"healthy before").unwrap();
            let mut paired = CoSaveStore::load_from_file(&healthy_sidecar).unwrap();
            paired.set_save_hash(Some(fablex_sdk::hash_file_sha256(&healthy).unwrap()));
            paired.save_to_file(&healthy_sidecar).unwrap();
            boot(&mods, core, "no_mods", "");
            fs::write(&slot, b"recovery save").unwrap();
            boot(&mods, core, "off", "[cosave]\non_unpaired = 'start_empty'");
            notify_game_loaded(&slot).unwrap();
            assert_eq!(
                active_script_host().unwrap().cosave_pairing(),
                fablex_sdk::PairingState::Fresh
            );
            let backup = backup_path(&sidecar);
            // The stale slot must stay protected across a switch to a healthy slot.
            notify_game_loaded(&healthy).unwrap();
            assert_original();
            notify_game_saving(&healthy).unwrap();
            fs::write(&healthy, b"healthy save").unwrap();
            notify_game_saved(&healthy).unwrap();
            assert!(!fs::read_dir(slot.parent().unwrap())
                .unwrap()
                .flatten()
                .any(|e| e
                    .file_name()
                    .to_string_lossy()
                    .starts_with("healthy.recovery-")));
            fs::write(&backup, b"prior backup").unwrap();
            assert!(notify_game_saving(&slot).is_err());
            assert!(notify_game_saved(&slot).is_err());
            assert!(!pending_cosave_path_for_save(&slot).exists());
            assert_eq!(fs::read(&backup).unwrap(), b"prior backup");
            assert_eq!(fs::read(&sidecar).unwrap(), original);
            notify_game_loaded(&slot).unwrap();
            fs::rename(&backup, backup.with_extension("old")).unwrap();
            notify_game_saving(&slot).unwrap();
            fs::write(&slot, b"normal save").unwrap();
            notify_game_saved(&slot).unwrap();
            assert_eq!(fs::read(&backup).unwrap(), original);
            assert_ne!(fs::read(&sidecar).unwrap(), original);
            shutdown_runtime();
        }
    });
}

fn backup_path(sidecar: &Path) -> PathBuf {
    let header = CoSaveStore::read_header_from_file(sidecar).unwrap();
    sidecar.with_extension(format!(
        "recovery-{:08x}-{:08x}.fablex.unread",
        header.header_crc32, header.body_crc32
    ))
}

#[test]
fn recovery_protects_unloaded_destinations_even_before_the_first_load() {
    run_isolated("recover_unloaded", || {
        for core in ["fablex", "sledgehammer"] {
            for (mode, policy) in [("once", "warn"), ("no_mods", "start_empty")] {
                let tmp = tempdir().unwrap();
                let mods = tmp.path().join("FableExtMods");
                install(&mods);
                let healthy = tmp.path().join("slots/healthy.sav");
                let healthy_backup = backup_path(&seed(&healthy, false));
                let cases = ["before", "after", "observer", "save_as"].map(|kind| {
                    let slot = healthy.with_file_name(format!("{kind}.sav"));
                    let sidecar = seed(&slot, false);
                    let original = fs::read(&sidecar).unwrap();
                    (kind, slot, sidecar, original)
                });
                boot(&mods, core, mode, "");
                for (_, slot, _, _) in &cases {
                    fs::write(slot, b"recovery save").unwrap();
                }
                boot(
                    &mods,
                    core,
                    "off",
                    &format!("[cosave]\non_unpaired = '{policy}'"),
                );
                for (kind, slot, sidecar, original) in cases {
                    let backup = backup_path(&sidecar);
                    if kind == "save_as" {
                        notify_game_loaded(&healthy).unwrap();
                        assert_original();
                        notify_game_saving(&healthy).unwrap();
                        fs::write(&healthy, b"normal paired save").unwrap();
                        notify_game_saved(&healthy).unwrap();
                        assert!(!healthy_backup.exists());
                    }
                    match kind {
                        "observer" => {
                            let observer = fablex_bridge_api::level0_save_observer();
                            assert!(observer.observe_path(&slot, true).is_some());
                            fs::write(&slot, kind).unwrap();
                            tick();
                            tick();
                            tick();
                        }
                        _ => {
                            if kind != "after" {
                                notify_game_saving(&slot).unwrap();
                            }
                            fs::write(&slot, kind).unwrap();
                            notify_game_saved(&slot).unwrap();
                        }
                    }
                    assert_eq!(fs::read(&backup).unwrap(), original, "{kind}");
                    assert_eq!(
                        CoSaveStore::read_header_from_file(&sidecar)
                            .unwrap()
                            .save_hash,
                        Some(fablex_sdk::hash_file_sha256(&slot).unwrap()),
                        "{kind}"
                    );
                }
                shutdown_runtime();
            }
        }
    });
}

#[test]
fn unavailable_recovery_marker_warns_and_blocks_adoption_after_restart() {
    run_isolated("recover_marker", || {
        for core in ["fablex", "sledgehammer"] {
            let tmp = tempdir().unwrap();
            let mods = tmp.path().join("FableExtMods");
            let slot = tmp.path().join("slots/hero.sav");
            install(&mods);
            let sidecar = seed(&slot, false);
            let original = fs::read(&sidecar).unwrap();
            boot(&mods, core, "off", "");
            notify_game_loaded(&slot).unwrap();
            let pending = notify_game_saving(&slot).unwrap();
            let snapshot = fs::read(&pending).unwrap();
            shutdown_runtime();
            let blocked = mods.join("_runtime/recovery_boundary.json");
            fs::create_dir(&blocked).unwrap();
            boot(&mods, core, "once", "");
            fs::write(&slot, b"changed during recovery").unwrap();
            shutdown_runtime();
            let log = fs::read_to_string(mods.join("_runtime/logs/fablex.jsonl")).unwrap();
            assert!(log.lines().any(|line| line.contains("FX-W060")
                && line.contains("recovery_boundary.json")
                && line.contains("move pending co-saves")));
            fs::remove_dir(blocked).unwrap();
            boot(&mods, core, "off", "");
            notify_game_loaded(&slot).unwrap();
            assert!(notify_game_saved(&slot).is_err());
            assert_eq!(fs::read(&pending).unwrap(), snapshot);
            assert_eq!(fs::read(&sidecar).unwrap(), original);
            shutdown_runtime();
        }
    });
}

#[test]
fn later_interrupted_saves_can_bind_but_preserve_the_pre_recovery_destination() {
    run_isolated("recover_later_pending", || {
        for core in ["fablex", "sledgehammer"] {
            for direct_load in [true, false] {
                let tmp = tempdir().unwrap();
                let mods = tmp.path().join("FableExtMods");
                let slot = tmp.path().join("slots/hero.sav");
                install(&mods);
                let sidecar = seed(&slot, false);
                let mut store = CoSaveStore::load_from_file(&sidecar).unwrap();
                let now = fablex_sdk::unix_now_ms();
                store.set_written_unix_ms(now - 5000);
                store.save_to_file(&sidecar).unwrap();
                let backup = backup_path(&sidecar);
                let original = fs::read(&sidecar).unwrap();
                // A prior normal boot already closed the recovery interval.
                fs::create_dir_all(mods.join("_runtime")).unwrap();
                fs::write(
                    mods.join("_runtime/recovery_boundary.json"),
                    serde_json::json!({"cutoff_ms": now - 3000, "recovery_open": false})
                        .to_string(),
                )
                .unwrap();
                let pending = pending_cosave_path_for_save(&slot);
                store.set_replaces(Some(fablex_sdk::hash_file_sha256(&slot).unwrap()));
                store.set_save_hash(None);
                store.set_written_unix_ms(now);
                store.set_pending(true);
                store.set_checkpoint(1);
                store.save_to_file(&pending).unwrap();
                fs::write(&slot, b"later normal save").unwrap();
                boot(&mods, core, "off", "");
                if direct_load {
                    notify_game_loaded(&slot).unwrap();
                    assert_original();
                } else {
                    reconcile_pending_cosaves();
                }
                assert!(!pending.exists());
                assert_eq!(fs::read(&backup).unwrap(), original);
                assert_eq!(
                    CoSaveStore::read_header_from_file(&sidecar)
                        .unwrap()
                        .save_hash,
                    Some(fablex_sdk::hash_file_sha256(&slot).unwrap())
                );
                shutdown_runtime();
            }
        }
    });
}

#[test]
fn rejected_completions_cannot_retry_from_a_different_world() {
    run_isolated("recover_receipts", || {
        for core in ["fablex", "sledgehammer"] {
            for kind in ["pending", "backup", "observer"] {
                let tmp = tempdir().unwrap();
                let mods = tmp.path().join("FableExtMods");
                install(&mods);
                let a = tmp.path().join("slots/a.sav");
                let b = a.with_file_name("b.sav");
                let sidecar = seed(&a, false);
                let original = fs::read(&sidecar).unwrap();
                fs::write(&b, b"other world").unwrap();
                let blocked = if kind == "pending" {
                    boot(&mods, core, "off", "");
                    notify_game_loaded(&a).unwrap();
                    notify_game_saving(&a).unwrap()
                } else {
                    let backup = backup_path(&sidecar);
                    fs::write(&backup, b"existing backup").unwrap();
                    backup
                };
                boot(&mods, core, "once", "");
                fs::write(&a, b"recovery write").unwrap();
                boot(&mods, core, "off", "");
                active_script_host()
                    .unwrap()
                    .exec_in_mod(
                        "keeper",
                        "trace",
                        "SAVES = 0; function on_save() SAVES = SAVES + 1 end",
                    )
                    .unwrap();
                if kind == "observer" {
                    assert!(fablex_bridge_api::level0_save_observer()
                        .observe_path(&a, true)
                        .is_some());
                    tick();
                } else {
                    assert!(notify_game_saved(&a).is_err());
                }
                fs::rename(&blocked, blocked.with_extension("archive")).unwrap();
                notify_game_loaded(&b).unwrap();
                notify_game_saved(&a).unwrap();
                assert_eq!(callbacks(), serde_json::json!(0), "{core}/{kind}");
                assert_eq!(fs::read(&sidecar).unwrap(), original);
                fs::write(&a, b"new normal write").unwrap();
                notify_game_saved(&a).unwrap();
                assert_eq!(callbacks(), serde_json::json!(1));
                assert_ne!(fs::read(&sidecar).unwrap(), original);
                shutdown_runtime();
            }
        }
    });
}
