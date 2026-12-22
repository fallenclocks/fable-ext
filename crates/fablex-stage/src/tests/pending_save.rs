//! Exercise the public save lifecycle against both cores with a fresh install per scenario.
use super::*;
use crate::lifecycle::{push_event, LifecycleEvent, LifecycleKind};
use fablex_bridge_api::{BridgeResult, PersistedModItem, PersistenceBridge};
use fablex_sdk::CoSaveStore;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

mod recovery;
mod rejected;
mod save_folder;
mod save_warnings;
mod save_work;
mod unread;

#[derive(Default)]
struct Inventory(Mutex<Vec<PersistedModItem>>);
impl PersistenceBridge for Inventory {
    fn list_mod_content(&self) -> BridgeResult<Vec<PersistedModItem>> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn strip_mod_content(&self) -> BridgeResult<Vec<PersistedModItem>> {
        Ok(std::mem::take(&mut *self.0.lock().unwrap()))
    }
    fn restore_mod_content(
        &self,
        items: &[PersistedModItem],
    ) -> BridgeResult<Vec<PersistedModItem>> {
        self.0.lock().unwrap().extend_from_slice(items);
        Ok(Vec::new())
    }
}

struct Fixture {
    core: &'static str,
    mods: PathBuf,
    saves: PathBuf,
    b: PathBuf,
    inventory: Arc<Inventory>,
    item: PersistedModItem,
}

fn assert_running_core(core: &str) {
    assert_eq!(boot_stage(), BootStage::Running);
    assert_eq!(
        sledgehammer_boot::stage() == Some(sledgehammer_rt::BootStage::Running),
        core == "sledgehammer"
    );
}

fn check_pending_save_isolation(core: &'static str) {
    let cases: &[fn(Fixture)] = &[
        partial_inventory_restore,
        inventory_failure_receipts,
        rejected::delayed_first_completion_after_strip_error,
        rejected::rejected_capture_across_queued_load,
        rejected::observer_only_recovery_after_rejection,
        late_inventory_bridge,
        delayed_snapshot_and_fresh_reuse,
        replaced_live_files,
        after_only_receipts,
        callback_order,
        ambiguous_level_zero_batch,
        pathless_load_blocks_live_saves,
        save_directory_does_not_identify_loads,
        only_final_load_affects_live_world,
        mixed_load_notifications,
        malformed_abi_load_detaches_world,
        #[cfg(windows)]
        unreadable_game_file_pauses_writes,
        queued_load_suppresses_inventory_restore,
        failed_notice_preserves_retired_snapshot,
        shutdown_drops_session_notices,
        queued_saves_use_only_the_current_world,
        unchanged_load_retires_cancelled_save,
        overlapping_inventory,
        crash_recovery,
        save_folder::a_cosave_next_to_its_save_is_still_read,
        save_folder::two_playthroughs_that_use_one_slot,
        save_warnings::the_next_start_shows_what_the_overlay_did_not,
    ];
    run_cases(core, cases);
}

fn run_cases(core: &'static str, cases: &[fn(Fixture)]) {
    for case in cases {
        let tmp = tempdir().unwrap();
        let mods = tmp.path().join("FableExtMods");
        let saves = tmp.path().join("slots");
        fs::create_dir_all(mods.join("_config")).unwrap();
        fs::create_dir_all(&saves).unwrap();
        fs::write(
            mods.join("_config/fablex.toml"),
            format!("[core]\nruntime = \"{core}\"\n[cosave]\nactor_limit_kib = 37\nmod_actor_limit_mib = 3\n"),
        )
        .unwrap();
        lua_mod(
            &mods,
            "keeper",
            r#"
            SAVES = 0
            function mark(slot)
                fablex.cosave.set("slot", slot)
                fablex.cosave.actor(77).set("slot", slot)
            end
            function on_save()
                SAVES = SAVES + 1
                fablex.cosave.set("callback", SAVES)
            end
        "#,
        );
        let _ = shutdown_runtime();
        let _ = crate::lifecycle::drain_events();
        let _ = forzatech_bridge::build_id::probe_current_process(Some(
            &mods.join("_runtime").join("cache"),
        ));
        bootstrap_runtime_with_dir(Some(&mods)).unwrap();
        assert_running_core(core);
        let inventory = Arc::new(Inventory::default());
        runtime::lock_runtime().as_mut().unwrap().test_persistence = Some(inventory.clone());
        let item = PersistedModItem {
            id: "keeper:token".into(),
            count: 3,
        };
        let b = saves.join("b.sav");
        fs::write(&b, b"world b").unwrap();

        case(Fixture {
            core,
            mods,
            saves,
            b,
            inventory,
            item,
        });
        shutdown_runtime();
    }
}

#[test]
fn pending_save_isolation_on_fablex() {
    run_isolated("pending_isolation", || {
        check_pending_save_isolation("fablex")
    });
}

#[test]
fn pending_save_isolation_on_sledgehammer() {
    run_isolated("pending_isolation_sh", || {
        check_pending_save_isolation("sledgehammer")
    });
}

#[test]
fn disabled_save_owners_keep_inventory_and_actor_data() {
    run_isolated("disabled_save_owners", || {
        for core in ["fablex", "sledgehammer"] {
            check_disabled_save_owners(core);
        }
    });
}

fn check_disabled_save_owners(core: &str) {
    let tmp = tempdir().unwrap();
    let mods = tmp.path().join("FableExtMods");
    let save = tmp.path().join("hero.sav");
    fs::create_dir_all(mods.join("_config")).unwrap();
    let sidecar = cosave_path_for_save(&save);
    fs::write(
        mods.join("_config/fablex.toml"),
        format!(
            "[core]\nruntime = '{core}'\n[cosave]\norphan_keep_saves = 0\nparked_bytes_max = 1\n"
        ),
    )
    .unwrap();
    let install = |id: &str, schema: u32| {
        lua_mod(&mods, id, "function on_load() end");
        let migrations = if schema == 4 {
            // The saved stage is a string, so this operation must roll back.
            serde_json::json!([{"from":3,"to":4,"ops":[{"op":"transform_number","key":"stage","scale":2}]}])
        } else {
            serde_json::json!([])
        };
        write_manifest(
            &mods.join(id),
            id,
            serde_json::json!({
                "tiers":{"scripts":["scripts/main.lua"]},
                "cosave":{"schema":schema,"migrations":migrations}
            }),
        );
    };
    install("healthy", 3);
    install("paused", 3);
    fs::rename(mods.join("paused"), mods.join("paused-v2")).unwrap();
    install("unlisted", 3);
    // An old F10 flag must not protect an absent owner just because another
    // installed mod now uses its directory.
    fs::rename(mods.join("unlisted"), mods.join("absent")).unwrap();
    crate::boot::set_user_mod_disabled(&mods, "absent", true).unwrap();
    // A real manifest error is recoverable. A stale enabled entry also
    // produces a boot error, but has no installed owner to protect.
    install("invalid", 3);
    let invalid = mods.join("invalid-v2");
    fs::rename(mods.join("invalid"), &invalid).unwrap();
    write_manifest(&invalid, "invalid", serde_json::json!({"schema_version":0}));
    // Both owners pass preflight, then disappear from the remounted plan
    // when the synthetic plugin fails during Stage 1.
    let native = mods.join("bad_native");
    write_manifest(
        &native,
        "bad_native",
        serde_json::json!({
            "tiers":{"plugins":["plugins/bad_native.dll"]},
            "cosave":{"schema":3}
        }),
    );
    fs::create_dir_all(native.join("plugins")).unwrap();
    fs::write(native.join("plugins/bad_native.dll"), b"not a library").unwrap();
    install("needs_native", 3);
    write_manifest(
        &mods.join("needs_native"),
        "needs_native",
        serde_json::json!({
            "dependencies":{"bad_native":">=1.0.0"},
            "tiers":{"scripts":["scripts/main.lua"]},
            "cosave":{"schema":3}
        }),
    );
    let order = mods.join("fablex_load_order.json");
    fs::write(&order, serde_json::json!({
        "schema_version": 1, "generated_by": "standalone", "generated_at": "2026-01-01T00:00:00Z",
        "mods": [
            {"mod_id":"healthy","enabled":true,"priority":0},
            {"mod_id":"paused","enabled":true,"priority":1},
            {"mod_id":"older","enabled":true,"priority":2},
            {"mod_id":"broken","enabled":true,"priority":3},
            {"mod_id":"unlisted","enabled":false,"priority":4},
            {"mod_id":"invalid","enabled":true,"priority":5},
            {"mod_id":"ghost","enabled":true,"priority":6},
            {"mod_id":"bad_native","enabled":true,"priority":7},
            {"mod_id":"needs_native","enabled":true,"priority":8}
        ]
    }).to_string()).unwrap();
    install("older", 2);
    install("broken", 4);
    crate::boot::set_user_mod_disabled(&mods, "paused", true).unwrap();

    let item = |owner: &str, count| PersistedModItem {
        id: format!("{owner}:token"),
        count,
    };
    fs::write(&save, b"before").unwrap();
    let mut seed = CoSaveStore::new();
    seed.set_save_hash(Some(fablex_sdk::hash_file_sha256(&save).unwrap()));
    let owners = [
        "healthy",
        "paused",
        "older",
        "broken",
        "unlisted",
        "absent",
        "invalid",
        "ghost",
        "bad_native",
        "needs_native",
    ];
    for owner in owners {
        seed.set_mod_schema_version(owner, 3).unwrap();
        let mut view = seed.scoped_mut(owner).unwrap();
        view.set_json("stage", &"original").unwrap();
        view.actor(77).unwrap().set_json("level", &7).unwrap();
    }
    let mut expected: std::collections::BTreeMap<_, _> =
        owners.into_iter().map(|id| (item(id, 3).id, 3)).collect();
    seed.set_isolated_mod_items(&expected);
    seed.save_to_file(&sidecar).unwrap();

    let inventory = Arc::new(Inventory::default());
    let boot = || {
        let _ = shutdown_runtime();
        let _ = forzatech_bridge::build_id::probe_current_process(Some(
            &mods.join("_runtime").join("cache"),
        ));
        bootstrap_runtime_with_dir(Some(&mods)).unwrap();
        assert_running_core(core);
        runtime::lock_runtime().as_mut().unwrap().test_persistence = Some(inventory.clone());
        notify_game_loaded(&save).unwrap();
    };
    boot();
    assert_eq!(
        active_script_host().unwrap().save_disabled_mods(),
        std::collections::BTreeSet::from(["older".into(), "broken".into()])
    );
    assert!(active_script_host()
        .unwrap()
        .mod_status("needs_native")
        .is_none());
    let protected = runtime::lock_runtime()
        .as_ref()
        .unwrap()
        .protected_save_mods(&["healthy".to_owned()].into(), &seed);
    assert_eq!(
        protected,
        std::collections::BTreeSet::from(
            [
                "paused",
                "older",
                "broken",
                "unlisted",
                "invalid",
                "bad_native",
                "needs_native"
            ]
            .map(String::from)
        )
    );
    assert_eq!(
        runtime::disabled_mods(),
        std::collections::BTreeSet::from(
            ["paused", "invalid", "ghost", "bad_native", "needs_native"].map(String::from)
        )
    );
    assert_eq!(inventory.list_mod_content().unwrap(), [item("healthy", 3)]);

    // Exercise the same owner set with an engine that reports no live actors.
    let swept = seed.prepare_for_save_with_protected_mods(
        &["healthy".to_owned()].into(),
        &protected,
        Some(&Default::default()),
        fablex_sdk::SaveSweepPolicy {
            orphan_keep_saves: Some(0),
            parked_bytes_max: 1,
        },
    );
    assert_eq!(swept.dropped_actor_entries, 3);
    assert_eq!(seed.actor_entry_count(), 7);
    assert!(seed
        .scoped("healthy")
        .unwrap()
        .actor(77)
        .unwrap()
        .get("level")
        .unwrap()
        .is_none());

    // A stale item left in the engine must be returned to the same world on
    // completion, without replacing the compatible count parked in the file.
    let stripped = vec![item("healthy", 5), item("older", 99)];
    *inventory.0.lock().unwrap() = stripped.clone();
    let pending = notify_game_saving(&save).unwrap();
    assert!(inventory.list_mod_content().unwrap().is_empty());
    expected.insert("healthy:token".into(), 5);
    assert_eq!(
        CoSaveStore::load_from_file(&pending)
            .unwrap()
            .isolated_mod_items(),
        expected
    );
    fs::write(&save, b"after").unwrap();
    notify_game_saved(&save).unwrap();
    assert_eq!(inventory.list_mod_content().unwrap(), stripped);
    let written = CoSaveStore::load_from_file(&sidecar).unwrap();
    assert_eq!(written.isolated_mod_items(), expected);
    assert_eq!(written.mod_total_bytes("absent"), 0);
    assert_eq!(written.mod_total_bytes("ghost"), 0);
    for id in &protected {
        assert!(written.is_mod_parked(id));
        assert_eq!(written.mod_schema_version(id), Some(3));
        let view = written.scoped(id).unwrap();
        assert_eq!(
            view.get_json::<String>("stage").unwrap().as_deref(),
            Some("original")
        );
        assert_eq!(
            view.actor(77).unwrap().get_json::<u32>("level").unwrap(),
            Some(7)
        );
    }

    shutdown_runtime();
    crate::boot::set_user_mod_disabled(&mods, "paused", false).unwrap();
    fs::remove_file(order).unwrap();
    fs::rename(invalid, mods.join("invalid")).unwrap();
    install("bad_native", 3);
    install("invalid", 3);
    install("older", 3);
    install("broken", 3);
    boot();
    assert_eq!(
        inventory.list_mod_content().unwrap(),
        [
            item("bad_native", 3),
            item("broken", 3),
            item("healthy", 5),
            item("invalid", 3),
            item("needs_native", 3),
            item("older", 3),
            item("paused", 3),
            item("unlisted", 3)
        ]
    );
    shutdown_runtime();
}

#[test]
fn loose_root_manifest_cannot_expire_a_hidden_disabled_owner() {
    run_isolated("loose_root_manifest", || {
        for core in ["fablex", "sledgehammer"] {
            let tmp = tempdir().unwrap();
            let mods = tmp.path().join("FableExtMods");
            let save = tmp.path().join("slot.sav");
            fs::create_dir_all(mods.join("_config")).unwrap();
            let sidecar = cosave_path_for_save(&save);
            fs::write(mods.join("_config/fablex.toml"), format!(
                "[core]\nruntime = '{core}'\n[cosave]\norphan_keep_saves = 0\nparked_bytes_max = 1\n"
            )).unwrap();
            write_manifest(&mods, "loose", serde_json::json!({}));
            lua_mod(&mods, "paused", "function on_load() end");
            crate::boot::set_user_mod_disabled(&mods, "paused", true).unwrap();
            fs::create_dir(mods.join("stale")).unwrap();
            fs::write(&save, b"initial").unwrap();
            let mut seed = CoSaveStore::new();
            seed.set_save_hash(Some(fablex_sdk::hash_file_sha256(&save).unwrap()));
            for id in ["paused", "stale"] {
                seed.scoped_mut(id)
                    .unwrap()
                    .set_json("progress", &42)
                    .unwrap();
            }
            seed.save_to_file(&sidecar).unwrap();

            // The loose manifest first hides all subfolders. Moving it one level
            // too deep still leaves discovery incomplete until correctly installed.
            let nested = mods.join("stale/loose");
            for pass in 0..3 {
                if pass == 1 {
                    fs::create_dir(&nested).unwrap();
                    fs::rename(mods.join("manifest.json"), nested.join("manifest.json")).unwrap();
                } else if pass == 2 {
                    fs::rename(&nested, mods.join("loose")).unwrap();
                }
                let _ = shutdown_runtime();
                let _ = forzatech_bridge::build_id::probe_current_process(Some(
                    &mods.join("_runtime").join("cache"),
                ));
                bootstrap_runtime_with_dir(Some(&mods)).unwrap();
                assert_running_core(core);
                notify_game_loaded(&save).unwrap();
                notify_game_saving(&save).unwrap();
                fs::write(&save, format!("layout {pass}")).unwrap();
                notify_game_saved(&save).unwrap();
                let saved = CoSaveStore::load_from_file(&sidecar).unwrap();
                assert_eq!(
                    saved
                        .scoped("paused")
                        .unwrap()
                        .get_json::<i32>("progress")
                        .unwrap(),
                    Some(42)
                );
                assert!(saved.is_mod_parked("paused"));
                // The empty directory alone grants no protection once all owners are known.
                assert_eq!(saved.mod_total_bytes("stale") == 0, pass == 2);
                shutdown_runtime();
            }
        }
    });
}

#[test]
fn incomplete_discovery_defers_only_inactive_owner_cleanup() {
    run_isolated("incomplete_discovery", || {
        for core in ["fablex", "sledgehammer"] {
            let tmp = tempdir().unwrap();
            let mods = tmp.path().join("FableExtMods");
            let save = tmp.path().join("slot.sav");
            fs::create_dir_all(mods.join("_config")).unwrap();
            let sidecar = cosave_path_for_save(&save);
            fs::write(mods.join("_config/fablex.toml"), format!(
                "[core]\nruntime = '{core}'\n[cosave]\norphan_keep_saves = 0\nparked_bytes_max = 1\n"
            )).unwrap();
            lua_mod(&mods, "healthy", "function on_load() end");
            fs::create_dir_all(mods.join("unknown")).unwrap();
            let manifest = mods.join("unknown/manifest.json");
            fs::write(&manifest, b"{").unwrap();
            fs::write(&save, b"original").unwrap();
            let mut seed = CoSaveStore::new();
            seed.set_save_hash(Some(fablex_sdk::hash_file_sha256(&save).unwrap()));
            seed.scoped_mut("unknown")
                .unwrap()
                .set_json("value", &7)
                .unwrap();
            seed.set_mod_schema_version("ledger_only", 4).unwrap();
            seed.save_to_file(&sidecar).unwrap();

            // Malformed JSON and a non-file manifest path both leave ownership
            // unknown. Once only an empty directory remains, cleanup can resume.
            for pass in 0..3 {
                if pass == 1 {
                    fs::remove_file(&manifest).unwrap();
                    fs::create_dir(&manifest).unwrap();
                } else if pass == 2 {
                    fs::remove_dir(&manifest).unwrap();
                }
                let _ = shutdown_runtime();
                let _ = forzatech_bridge::build_id::probe_current_process(Some(
                    &mods.join("_runtime").join("cache"),
                ));
                bootstrap_runtime_with_dir(Some(&mods)).unwrap();
                assert_running_core(core);
                notify_game_loaded(&save).unwrap();
                let host = active_script_host().unwrap();
                host.cosave()
                    .lock()
                    .unwrap()
                    .scoped_mut("healthy")
                    .unwrap()
                    .set_json("progress", &pass)
                    .unwrap();
                notify_game_saving(&save).unwrap();
                fs::write(&save, format!("updated {pass}")).unwrap();
                notify_game_saved(&save).unwrap();
                let saved = CoSaveStore::load_from_file(&sidecar).unwrap();
                assert_eq!(
                    saved
                        .scoped("healthy")
                        .unwrap()
                        .get_json::<i32>("progress")
                        .unwrap(),
                    Some(pass)
                );
                assert!(!saved.is_mod_parked("healthy"));
                if pass < 2 {
                    assert_eq!(
                        saved
                            .scoped("unknown")
                            .unwrap()
                            .get_json::<i32>("value")
                            .unwrap(),
                        Some(7)
                    );
                    assert_eq!(saved.mod_schema_version("ledger_only"), Some(4));
                    assert!(saved.is_mod_parked("ledger_only"));
                } else {
                    assert_eq!(saved.mod_total_bytes("unknown"), 0);
                    assert_eq!(saved.mod_schema_version("ledger_only"), None);
                }
                shutdown_runtime();
            }
        }
    });
}

fn mark(slot: &str) {
    active_script_host()
        .unwrap()
        .exec_in_mod("keeper", "mark", &format!("mark('{slot}')"))
        .unwrap();
}

fn callbacks() -> serde_json::Value {
    active_script_host()
        .unwrap()
        .eval_json_in_mod("keeper", "count", "return SAVES")
        .unwrap()
}

fn tick() {
    assert_eq!(tick_runtime(0.016), fablex_abi::FablexStatus::Ok);
}

#[derive(Clone, Copy, PartialEq)]
enum InventoryMode {
    Complete,
    MissingItem,
    StripError,
    RestoreError,
}

struct FallibleInventory {
    live: Arc<Inventory>,
    mode: Mutex<InventoryMode>,
    store: Arc<Mutex<CoSaveStore>>,
}

impl FallibleInventory {
    fn check(&self, failure: InventoryMode) -> BridgeResult<()> {
        assert!(
            self.store.try_lock().is_ok(),
            "bridge called with store locked"
        );
        if *self.mode.lock().unwrap() == failure {
            return Err(fablex_bridge_api::BridgeError::GameplayUnavailable {
                feature: "inventory",
                reason: "test failure".into(),
            });
        }
        Ok(())
    }
}

impl PersistenceBridge for FallibleInventory {
    fn list_mod_content(&self) -> BridgeResult<Vec<PersistedModItem>> {
        self.live.list_mod_content()
    }
    fn strip_mod_content(&self) -> BridgeResult<Vec<PersistedModItem>> {
        self.check(InventoryMode::StripError)?;
        self.live.strip_mod_content()
    }
    fn restore_mod_content(
        &self,
        items: &[PersistedModItem],
    ) -> BridgeResult<Vec<PersistedModItem>> {
        self.check(InventoryMode::RestoreError)?;
        if *self.mode.lock().unwrap() == InventoryMode::MissingItem {
            let (parked, active): (Vec<_>, Vec<_>) = items
                .iter()
                .cloned()
                .partition(|row| row.id == "keeper:missing");
            self.live.restore_mod_content(&active)?;
            Ok(parked)
        } else {
            self.live.restore_mod_content(items)
        }
    }
}

fn partial_inventory_restore(f: Fixture) {
    use InventoryMode::*;
    let bridge = Arc::new(FallibleInventory {
        live: f.inventory.clone(),
        mode: Mutex::new(Complete),
        store: active_script_host().unwrap().cosave().clone(),
    });
    runtime::lock_runtime().as_mut().unwrap().test_persistence = Some(bridge.clone());
    let missing = PersistedModItem {
        id: "keeper:missing".into(),
        count: 4,
    };
    let save = f.saves.join("partial.sav");
    let sidecar = cosave_path_for_save(&save);
    let rows = || {
        CoSaveStore::load_from_file(&sidecar)
            .unwrap()
            .isolated_mod_items()
    };
    let write = |bytes: &[u8]| {
        notify_game_saving(&save).unwrap();
        fs::write(&save, bytes).unwrap();
        notify_game_saved(&save).unwrap();
    };
    *f.inventory.0.lock().unwrap() = vec![missing.clone(), f.item.clone()];
    write(b"original");
    *bridge.mode.lock().unwrap() = MissingItem;
    for count in [7, 2] {
        notify_game_loaded(&save).unwrap();
        let mut active = f.inventory.list_mod_content().unwrap();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, f.item.id);
        active[0].count = count;
        *f.inventory.0.lock().unwrap() = active;
        write(&[count as u8]);
        assert_eq!(rows()[&missing.id], missing.count);
        assert_eq!(rows()[&f.item.id], count);
    }

    // Partial return after the strip must also survive the next capture.
    *bridge.mode.lock().unwrap() = Complete;
    notify_game_loaded(&save).unwrap();
    *bridge.mode.lock().unwrap() = MissingItem;
    write(b"return");
    write(b"repeat");
    assert_eq!(rows()[&missing.id], missing.count);

    // An uncertain inventory cannot authorize a new capture or an after-only write.
    let original = fs::read(&sidecar).unwrap();
    for mode in [StripError, RestoreError] {
        *bridge.mode.lock().unwrap() = mode;
        assert!(notify_game_loaded(&save).is_err());
        assert!(notify_game_saving(&save).is_err());
        let other = f.saves.join("unknown.sav");
        fs::write(&other, b"untrusted").unwrap();
        assert!(notify_game_saved(&other).is_err());
        assert!(!cosave_path_for_save(&other).exists());
        assert!(!pending_cosave_path_for_save(&save).exists());
        assert_eq!(fs::read(&sidecar).unwrap(), original);
    }
    *bridge.mode.lock().unwrap() = Complete;
    notify_game_loaded(&save).unwrap();
    *bridge.mode.lock().unwrap() = StripError;
    assert!(notify_game_saving(&save).is_err());
    fs::write(&save, b"strip failed").unwrap();
    assert!(notify_game_saved(&save).is_err());
    assert_eq!(fs::read(&sidecar).unwrap(), original);
    *bridge.mode.lock().unwrap() = Complete;
    fs::write(&save, b"repeat").unwrap();
    notify_game_loaded(&save).unwrap();

    // A completed capture remains valid even when the bridge cannot put items back.
    *bridge.mode.lock().unwrap() = RestoreError;
    write(b"failed return");
    assert_eq!(rows()[&missing.id], missing.count);
    assert!(notify_game_saving(&save).is_err());
    *bridge.mode.lock().unwrap() = Complete;
    notify_game_loaded(&save).unwrap();
    let mut restored = f.inventory.0.lock().unwrap();
    assert!(restored.contains(&missing));
    restored.retain(|row| row.id != missing.id);
    drop(restored);
    write(b"consumed");
    assert!(!rows().contains_key(&missing.id));
}

fn inventory_failure_receipts(f: Fixture) {
    use InventoryMode::*;
    let bridge = Arc::new(FallibleInventory {
        live: f.inventory.clone(),
        mode: Mutex::new(Complete),
        store: active_script_host().unwrap().cosave().clone(),
    });
    runtime::lock_runtime().as_mut().unwrap().test_persistence = Some(bridge.clone());
    for observed in [false, true] {
        let a = f.saves.join(format!("failed_{observed}.sav"));
        fs::write(&a, b"original").unwrap();
        mark("A");
        let sidecar = notify_game_saved(&a).unwrap();
        let original = fs::read(&sidecar).unwrap();
        let before = callbacks();
        *bridge.mode.lock().unwrap() = StripError;
        if observed {
            fs::write(&a, b"changed").unwrap();
            let observer = fablex_bridge_api::level0_save_observer();
            observer.set_save_dir(Some(&f.saves));
            assert!(observer.observe_path(&a, true).is_some());
            tick();
            observer.set_save_dir(None);
            assert!(!pending_cosave_path_for_save(&a).exists());
        } else {
            assert!(notify_game_saving(&a).is_err());
            fs::write(&a, b"changed").unwrap();
            assert!(notify_game_saved(&a).is_err());
            assert!(notify_game_saved(&a).is_err());
        }
        *bridge.mode.lock().unwrap() = Complete;
        if observed {
            // The failed capture must stay retired even when the last queued
            // world has no identity and the bridge has recovered meanwhile.
            *f.inventory.0.lock().unwrap() = vec![f.item.clone()];
            for path in [Some(a.clone()), None] {
                push_event(LifecycleEvent {
                    kind: LifecycleKind::Loaded,
                    path,
                });
            }
            tick();
            assert_eq!(
                f.inventory.list_mod_content().unwrap(),
                std::slice::from_ref(&f.item)
            );
            assert!(notify_game_saving(&a).unwrap_err().contains("unidentified"));
        }
        notify_game_loaded(&f.b).unwrap();
        assert!(f.inventory.list_mod_content().unwrap().is_empty());
        mark("B");
        notify_game_saved(&a).unwrap();
        assert_eq!(callbacks(), before);
        assert_eq!(fs::read(&sidecar).unwrap(), original);
        notify_game_saving(&a).unwrap();
        fs::write(&a, b"intentional").unwrap();
        notify_game_saved(&a).unwrap();
        assert_ne!(fs::read(&sidecar).unwrap(), original);
        assert_eq!(callbacks().as_u64().unwrap(), before.as_u64().unwrap() + 1);
    }
}

fn late_inventory_bridge(f: Fixture) {
    let save = f.saves.join("late.sav");
    let sidecar = cosave_path_for_save(&save);
    let rows = || {
        CoSaveStore::load_from_file(&sidecar)
            .unwrap()
            .isolated_mod_items()
    };
    let write = |label: &str| {
        notify_game_saving(&save).unwrap();
        assert!(f.inventory.list_mod_content().unwrap().is_empty());
        fs::write(&save, label).unwrap();
        notify_game_saved(&save).unwrap();
    };
    *f.inventory.0.lock().unwrap() = vec![f.item.clone()];
    write("original");
    runtime::lock_runtime().as_mut().unwrap().test_persistence = None;
    notify_game_loaded(&save).unwrap();
    f.inventory.0.lock().unwrap().clear();
    runtime::lock_runtime().as_mut().unwrap().test_persistence = Some(f.inventory.clone());
    write("empty bridge");
    assert_eq!(rows()[&f.item.id], f.item.count);
    let stale = vec![
        PersistedModItem {
            id: f.item.id.clone(),
            count: 99,
        },
        PersistedModItem {
            id: "keeper:outgoing".into(),
            count: 7,
        },
    ];
    *f.inventory.0.lock().unwrap() = stale.clone();
    write("late bridge");
    assert_eq!(f.inventory.list_mod_content().unwrap(), stale);
    assert_eq!(rows().len(), 1);
    assert_eq!(rows()[&f.item.id], f.item.count);
    notify_game_loaded(&save).unwrap();
    assert_eq!(
        f.inventory.list_mod_content().unwrap(),
        std::slice::from_ref(&f.item)
    );
    f.inventory.0.lock().unwrap()[0].count = 2;
    write("restored");
    assert_eq!(rows()[&f.item.id], 2);
}

fn delayed_snapshot_and_fresh_reuse(f: Fixture) {
    let Fixture {
        saves,
        b,
        inventory,
        item,
        ..
    } = f;
    let host = active_script_host().unwrap();
    let check_slot = |path: &std::path::Path, slot: &str| {
        let store = CoSaveStore::load_from_file(&cosave_path_for_save(path)).unwrap();
        assert_eq!(
            store.save_hash(),
            Some(fablex_sdk::hash_file_sha256(path).unwrap())
        );
        let view = store.scoped("keeper").unwrap();
        assert_eq!(
            view.get_json::<String>("slot").unwrap().as_deref(),
            Some(slot)
        );
        assert_eq!(
            view.actor(77)
                .unwrap()
                .get_json::<String>("slot")
                .unwrap()
                .as_deref(),
            Some(slot)
        );
        assert!(view.get("callback").unwrap().is_none());
        assert_eq!(store.isolated_mod_items()["keeper:token"], 3);
    };
    for mode in ["poll", "direct", "same", "pathless"] {
        let a = saves.join(format!("{mode}.sav"));
        mark(mode);
        *inventory.0.lock().unwrap() = vec![item.clone()];
        let observer = fablex_bridge_api::level0_save_observer();
        observer.set_save_dir(Some(&saves));
        assert!(observer.observe_path(&a, true).is_some());
        fs::write(&a, mode).unwrap();
        tick(); // First stat only. The save has not settled yet.
        observer.set_save_dir(None);
        assert!(pending_cosave_path_for_save(&a).is_file());
        assert!(inventory.list_mod_content().unwrap().is_empty());
        match mode {
            "pathless" => {
                push_event(LifecycleEvent {
                    kind: LifecycleKind::Loaded,
                    path: None,
                });
                tick();
            }
            "same" => {
                notify_game_loaded(&a).unwrap();
                notify_game_loaded(&a).unwrap();
                assert_eq!(
                    inventory.list_mod_content().unwrap(),
                    std::slice::from_ref(&item)
                );
            }
            _ => {
                notify_game_loaded(&b).unwrap();
                notify_game_loaded(&b).unwrap();
            }
        }
        mark("b");
        let before = host.cosave().lock().unwrap().to_bytes().unwrap();
        if mode == "direct" {
            notify_game_saved(&a).unwrap();
        } else {
            tick();
        }
        check_slot(&a, mode);
        // The captured snapshot finished. A duplicate cannot claim that new
        // writes are succeeding while a pathless load still has them paused.
        if mode == "pathless" {
            assert!(notify_game_saved(&a).is_err());
        } else {
            notify_game_saved(&a).unwrap();
        }
        check_slot(&a, mode);
        assert_eq!(callbacks(), serde_json::json!(0));
        assert_eq!(host.cosave().lock().unwrap().to_bytes().unwrap(), before);
        assert_eq!(
            inventory.list_mod_content().unwrap().len(),
            usize::from(mode == "same")
        );
    }

    notify_game_loaded(&b).unwrap();
    mark("b");

    // A fresh before-save in this world can reuse the retired path.
    let a = saves.join("direct.sav");
    *inventory.0.lock().unwrap() = vec![item.clone()];
    notify_game_saving(&a).unwrap();
    fs::write(&a, b"new bytes in this world").unwrap();
    notify_game_saved(&a).unwrap();
    let sidecar = cosave_path_for_save(&a);
    let fresh = fs::read(&sidecar).unwrap();
    notify_game_saved(&a).unwrap();
    assert_eq!(fs::read(&sidecar).unwrap(), fresh);
    assert_eq!(callbacks(), serde_json::json!(1));
    assert_eq!(
        inventory.list_mod_content().unwrap(),
        std::slice::from_ref(&item)
    );
}

fn replacement() -> CoSaveStore {
    let mut newer = CoSaveStore::new();
    newer
        .scoped_mut("keeper")
        .unwrap()
        .set("new", b"replacement")
        .unwrap();

    newer
}

fn replaced_live_files(f: Fixture) {
    let Fixture {
        saves,
        inventory,
        item,
        ..
    } = f;
    *inventory.0.lock().unwrap() = vec![item.clone()];
    let newer = replacement();
    // Check both destinations in both the discard and bind paths. Restoration
    // must happen exactly once even though no save callback may run.
    for change_save in [false, true] {
        for change_pending in [false, true] {
            let path = saves.join(format!("recheck_{change_save}_{change_pending}.sav"));
            fs::write(&path, b"before").unwrap();
            let sidecar = cosave_path_for_save(&path);
            CoSaveStore::new().save_to_file(&sidecar).unwrap();
            let pending = notify_game_saving(&path).unwrap();
            assert!(inventory.list_mod_content().unwrap().is_empty());
            if change_save {
                fs::write(&path, b"after").unwrap();
            }
            newer
                .save_to_file(if change_pending { &pending } else { &sidecar })
                .unwrap();
            let expected = [fs::read(&pending).unwrap(), fs::read(&sidecar).unwrap()];
            assert!(notify_game_saved(&path).is_err());
            notify_game_saved(&path).unwrap();
            assert_eq!(
                [fs::read(&pending).unwrap(), fs::read(&sidecar).unwrap()],
                expected
            );
            assert_eq!(
                inventory.list_mod_content().unwrap(),
                std::slice::from_ref(&item)
            );
            assert_eq!(callbacks(), serde_json::json!(0));
        }
    }
}

fn after_only_receipts(f: Fixture) {
    let Fixture {
        saves,
        b,
        inventory,
        item,
        ..
    } = f;
    *inventory.0.lock().unwrap() = vec![item.clone()];
    // Missing save and pending files produce no hash. This must not block
    // the next readable after-only write to the same destination.
    let missing = saves.join("missing.sav");
    let pending = notify_game_saving(&missing).unwrap();
    fs::remove_file(pending).unwrap();
    tick();
    assert_eq!(
        inventory.list_mod_content().unwrap(),
        std::slice::from_ref(&item)
    );
    fs::write(&missing, b"first readable save").unwrap();
    let destination = notify_game_saved(&missing).unwrap();
    assert_eq!(callbacks(), serde_json::json!(1));
    let saved = fs::read(&destination).unwrap();
    notify_game_loaded(&b).unwrap();
    mark("other");
    notify_game_saved(&missing).unwrap();
    assert_eq!(callbacks(), serde_json::json!(1));
    assert_eq!(fs::read(&destination).unwrap(), saved);
    fs::write(&missing, b"new after-only bytes").unwrap();
    notify_game_saved(&missing).unwrap();
    assert_eq!(callbacks(), serde_json::json!(2));
    assert_ne!(fs::read(&destination).unwrap(), saved);
}

fn callback_order(f: Fixture) {
    let Fixture {
        saves,
        inventory,
        item,
        ..
    } = f;
    *inventory.0.lock().unwrap() = vec![item.clone()];
    // A live before-save owes exactly one callback, with either completion order.
    for (i, early) in [true, false].into_iter().enumerate() {
        let slot = saves.join(format!("live_{i}.sav"));
        notify_game_saving(&slot).unwrap();
        fs::write(&slot, format!("live {i}")).unwrap();
        if early {
            notify_game_saved(&slot).unwrap();
        }
        tick();
        tick();
        let completed = CoSaveStore::load_from_file(&cosave_path_for_save(&slot)).unwrap();
        assert_eq!(
            completed
                .scoped("keeper")
                .unwrap()
                .get_json::<usize>("callback")
                .unwrap(),
            Some(1 + i)
        );
        notify_game_saved(&slot).unwrap();
        assert_eq!(callbacks(), serde_json::json!(1 + i));
        assert_eq!(
            inventory.list_mod_content().unwrap(),
            std::slice::from_ref(&item)
        );
    }
}

fn ambiguous_level_zero_batch(f: Fixture) {
    let Fixture { saves, b, .. } = f;
    // Independent queues cannot establish which world owns this write.
    let c = saves.join("ambiguous.sav");
    let observer = fablex_bridge_api::level0_save_observer();
    observer.set_save_dir(Some(&saves));
    push_event(LifecycleEvent {
        kind: LifecycleKind::Loaded,
        path: Some(b.clone()),
    });
    assert!(observer.observe_path(&c, true).is_some());
    fs::write(&c, b"ambiguous write").unwrap();
    tick();
    tick();
    // An immediate load also arrives too late to attribute an undrained write.
    let direct = saves.join("direct_ambiguous.sav");
    assert!(observer.observe_path(&direct, true).is_some());
    fs::write(&direct, b"write before direct load").unwrap();
    notify_game_loaded(&b).unwrap();
    observer.set_save_dir(None);
    tick();
    tick();
    mark("incoming");
    notify_game_saved(&direct).unwrap();
    notify_game_saved(&c).unwrap();
    assert!(!pending_cosave_path_for_save(&direct).exists());
    assert!(!cosave_path_for_save(&direct).exists());
    assert!(!pending_cosave_path_for_save(&c).exists());
    assert!(!cosave_path_for_save(&c).exists());
    assert_eq!(callbacks(), serde_json::json!(0));

    fs::write(&direct, b"later write").unwrap();
    notify_game_saved(&direct).unwrap();
    assert!(cosave_path_for_save(&direct).is_file());
    assert_eq!(callbacks(), serde_json::json!(1));

    // A successful save explicitly ordered after the final load supersedes
    // the ambiguous observation of the same file.
    observer.set_save_dir(Some(&saves));
    assert!(observer.observe_path(&c, true).is_some());
    fs::write(&c, b"ordered save").unwrap();
    push_event(LifecycleEvent {
        kind: LifecycleKind::Loaded,
        path: Some(b),
    });
    push_event(LifecycleEvent {
        kind: LifecycleKind::Saved,
        path: Some(c.clone()),
    });
    tick();
    observer.set_save_dir(None);
    assert!(cosave_path_for_save(&c).is_file());
    assert_eq!(callbacks(), serde_json::json!(2));
}

fn pathless_load_blocks_live_saves(f: Fixture) {
    let host = active_script_host().unwrap();
    mark("original");
    let saved = notify_game_saved(&f.b).unwrap();
    let original = fs::read(&saved).unwrap();
    assert_eq!(host.cosave_pairing(), fablex_sdk::PairingState::Paired);
    push_event(LifecycleEvent {
        kind: LifecycleKind::Loaded,
        path: None,
    });
    tick();
    assert_eq!(host.cosave_pairing(), fablex_sdk::PairingState::Fresh);
    {
        let shared = host.cosave();
        let store = shared.lock().unwrap();
        assert_eq!(store.actor_limits().bytes_per_actor, 37 * 1024);
        assert_eq!(store.actor_limits().bytes_per_mod, 3 * 1024 * 1024);
        assert!(store.journal_enabled());
        assert!(store.journal().is_empty());
        let view = store.scoped("keeper").unwrap();
        assert!(view.get("slot").unwrap().is_none());
        assert!(view.actor(77).unwrap().get("slot").unwrap().is_none());
    }
    mark("detached");
    let other = f.saves.join("detached.sav");
    fs::write(&other, b"unknown world").unwrap();
    assert!(notify_game_saving(&other).is_err());
    assert!(notify_game_saved(&other).is_err());
    assert!(notify_game_saved(&other).is_err());
    assert!(!pending_cosave_path_for_save(&other).exists());
    assert!(!cosave_path_for_save(&other).exists());

    let observer = fablex_bridge_api::level0_save_observer();
    observer.set_save_dir(Some(&f.saves));
    assert!(observer.observe_path(&f.b, true).is_some());
    let observed = f.saves.join("observed.sav");
    fs::write(&observed, b"observed").unwrap();
    assert!(observer.observe_path(&observed, true).is_some());
    tick();
    tick();
    observer.set_save_dir(None);
    assert!(notify_game_saved(&observed).is_err());
    assert!(!cosave_path_for_save(&observed).exists());
    assert_eq!(fs::read(&saved).unwrap(), original);
    assert!(!pending_cosave_path_for_save(&f.b).exists());
    assert_eq!(callbacks(), serde_json::json!(1));

    notify_game_loaded(&f.b).unwrap();
    assert_eq!(host.cosave_pairing(), fablex_sdk::PairingState::Paired);
    notify_game_saving(&other).unwrap();
    fs::write(&other, b"resolved world").unwrap();
    let resumed = notify_game_saved(&other).unwrap();
    let store = CoSaveStore::load_from_file(&resumed).unwrap();
    assert_eq!(
        store
            .scoped("keeper")
            .unwrap()
            .get_json::<String>("slot")
            .unwrap()
            .as_deref(),
        Some("original")
    );
    assert_eq!(callbacks(), serde_json::json!(2));
}

fn save_directory_does_not_identify_loads(f: Fixture) {
    let a = f.saves.join("a.sav");
    fs::write(&a, b"world a").unwrap();
    let stamp = |p: &std::path::Path, offset: u64| {
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + offset);
        fs::OpenOptions::new()
            .write(true)
            .open(p)
            .unwrap()
            .set_modified(time)
            .unwrap();
    };
    mark("A");
    let first = notify_game_saved(&a).unwrap();
    stamp(&a, 0);
    mark("B");
    let second = notify_game_saved(&f.b).unwrap();
    stamp(&f.b, 10);
    let originals = || [fs::read(&first).unwrap(), fs::read(&second).unwrap()];
    let bytes = originals();
    restart_with_scan(&f.mods, f.core, &f.saves);
    let host = active_script_host().unwrap();
    let metadata = f.saves.join("index.json");
    for candidate in [&f.b, &metadata] {
        if candidate == &metadata {
            fs::write(&metadata, b"{}").unwrap();
            stamp(&metadata, 20);
        }
        assert_eq!(
            crate::lifecycle::newest_save_in(&f.saves, None).as_ref(),
            Some(candidate)
        );
        notify_game_loaded(&a).unwrap();
        assert_eq!(host.cosave_pairing(), fablex_sdk::PairingState::Paired);
        push_event(LifecycleEvent {
            kind: LifecycleKind::Loaded,
            path: None,
        });
        tick();
        assert_eq!(host.cosave_pairing(), fablex_sdk::PairingState::Fresh);
        {
            let shared = host.cosave();
            let store = shared.lock().unwrap();
            let view = store.scoped("keeper").unwrap();
            assert!(view.get("slot").unwrap().is_none());
            assert!(view.actor(77).unwrap().get("slot").unwrap().is_none());
        }
        let unknown = f.saves.join(if candidate == &f.b {
            "unknown1.sav"
        } else {
            "unknown2.sav"
        });
        assert!(notify_game_saving(&unknown).is_err());
        assert!(notify_game_saved(&unknown).is_err());
        assert!(!pending_cosave_path_for_save(&unknown).exists());
        assert!(!cosave_path_for_save(&unknown).exists());
        assert_eq!(originals(), bytes);
        assert!(!cosave_path_for_save(&metadata).exists());
    }
    for invalid in [
        PathBuf::new(),
        f.saves.clone(),
        f.saves.join("missing.sav"),
        first.clone(),
    ] {
        notify_game_loaded(&a).unwrap();
        assert!(notify_game_loaded(&invalid).is_err());
        assert!(notify_game_saving(&a).is_err());
    }
    push_event(LifecycleEvent {
        kind: LifecycleKind::Loaded,
        path: Some(a),
    });
    tick();
    let resumed = f.saves.join("resumed.sav");
    fs::write(&resumed, b"resumed").unwrap();
    let written = notify_game_saved(&resumed).unwrap();
    let store = CoSaveStore::load_from_file(&written).unwrap();
    assert_eq!(
        store
            .scoped("keeper")
            .unwrap()
            .get_json::<String>("slot")
            .unwrap()
            .as_deref(),
        Some("A")
    );
    assert_eq!(originals(), bytes);
    shutdown_runtime();
    let log = fs::read_to_string(f.mods.join("_runtime/logs/fablex.jsonl")).unwrap();
    assert!(log
        .lines()
        .any(|line| line.contains("FX-W060") && line.contains("Load path unknown")));
}

fn only_final_load_affects_live_world(f: Fixture) {
    let a = f.saves.join("a.sav");
    let item = |count| PersistedModItem {
        count,
        ..f.item.clone()
    };
    for (path, name, count) in [(&a, "A", 11), (&f.b, "B", 22)] {
        mark(name);
        *f.inventory.0.lock().unwrap() = vec![item(count)];
        notify_game_saving(path).unwrap();
        fs::write(path, name).unwrap();
        notify_game_saved(path).unwrap();
    }
    let host = active_script_host().unwrap();
    host.exec_in_mod(
        "keeper",
        "trace",
        r#"
        TRACE = ""
        function on_load() TRACE = TRACE .. fablex.cosave.get("slot") end
        function on_world_ready() TRACE = TRACE .. "R" end
    "#,
    )
    .unwrap();
    let trace = || {
        host.eval_json_in_mod("keeper", "trace", "return TRACE")
            .unwrap()
    };
    // A captured save may still finish between loads, but the engine inventory
    // already belongs to the last world in this batch.
    mark("outgoing");
    let delayed = f.saves.join("delayed.sav");
    notify_game_saving(&delayed).unwrap();
    fs::write(&delayed, b"delayed").unwrap();
    *f.inventory.0.lock().unwrap() = vec![item(44)];
    for (kind, path) in [
        (LifecycleKind::Loaded, Some(a.clone())),
        (LifecycleKind::WorldLoaded, None),
        (LifecycleKind::Saved, Some(delayed.clone())),
        (LifecycleKind::Loaded, None),
    ] {
        push_event(LifecycleEvent { kind, path });
    }
    tick();
    assert_eq!(trace(), serde_json::json!(""));
    assert_eq!(f.inventory.list_mod_content().unwrap(), [item(44)]);
    assert_eq!(host.cosave_pairing(), fablex_sdk::PairingState::Fresh);
    let store = CoSaveStore::load_from_file(&cosave_path_for_save(&delayed)).unwrap();
    assert_eq!(
        store.save_hash(),
        Some(fablex_sdk::hash_file_sha256(&delayed).unwrap())
    );
    assert_eq!(
        store
            .scoped("keeper")
            .unwrap()
            .get_json::<String>("slot")
            .unwrap()
            .as_deref(),
        Some("outgoing")
    );
    assert!(notify_game_saving(&a).is_err());

    for path in [a, f.b] {
        push_event(LifecycleEvent {
            kind: LifecycleKind::Loaded,
            path: Some(path),
        });
        push_event(LifecycleEvent {
            kind: LifecycleKind::WorldLoaded,
            path: None,
        });
    }
    tick();
    assert_eq!(trace(), serde_json::json!("BR"));
    assert_eq!(f.inventory.list_mod_content().unwrap(), [item(22)]);
    assert_eq!(host.cosave_pairing(), fablex_sdk::PairingState::Paired);
}

fn mixed_load_notifications(f: Fixture) {
    let a = f.saves.join("slot.fablextest.sav");
    fs::write(&a, b"world a").unwrap();
    mark("A");
    notify_game_saved(&a).unwrap();
    mark("B");
    let b_sidecar = notify_game_saved(&f.b).unwrap();
    let original = fs::read(&b_sidecar).unwrap();
    notify_game_loaded(&a).unwrap();
    let host = active_script_host().unwrap();
    let slot = || {
        host.eval_json_in_mod("keeper", "slot", "return fablex.cosave.get('slot')")
            .unwrap()
    };
    assert_eq!(slot(), serde_json::json!("A"));
    host.exec_in_mod(
        "keeper",
        "trace",
        r#"
        TRACE = ""
        function on_world_ready() TRACE = TRACE .. "R" end
        function on_load() TRACE = TRACE .. fablex.cosave.get("slot") end
    "#,
    )
    .unwrap();
    let trace = || {
        host.eval_json_in_mod("keeper", "trace", "return TRACE")
            .unwrap()
    };

    let captured = f.saves.join("captured.sav");
    notify_game_saving(&captured).unwrap();
    fs::write(&captured, b"captured").unwrap();
    push_event(LifecycleEvent {
        kind: LifecycleKind::WorldLoaded,
        path: None,
    });
    push_event(LifecycleEvent {
        kind: LifecycleKind::Loaded,
        path: None,
    });
    assert!(notify_game_saving(&f.b).is_err());
    assert_eq!(reconcile_pending_cosaves(), 0);
    assert!(notify_game_saved(&f.b).is_err());
    assert_eq!(fs::read(&b_sidecar).unwrap(), original);
    assert_eq!(trace(), serde_json::json!(""));
    let restored = notify_game_saved(&captured).unwrap();
    let store = CoSaveStore::load_from_file(&restored).unwrap();
    assert_eq!(
        store
            .scoped("keeper")
            .unwrap()
            .get_json::<String>("slot")
            .unwrap()
            .as_deref(),
        Some("A")
    );

    push_event(LifecycleEvent {
        kind: LifecycleKind::Loaded,
        path: Some(a),
    });
    push_event(LifecycleEvent {
        kind: LifecycleKind::WorldLoaded,
        path: None,
    });
    notify_game_loaded(&f.b).unwrap();
    tick();
    assert_eq!(trace(), serde_json::json!("B"));
    assert_eq!(slot(), serde_json::json!("B"));
}

#[expect(
    unsafe_code,
    reason = "Exercise the C ABI with controlled path buffers"
)]
fn malformed_abi_load_detaches_world(f: Fixture) {
    use fablex_abi::FablexStatus;
    let a = f.saves.join("a.sav");
    fs::write(&a, b"world a").unwrap();
    mark("A");
    notify_game_saved(&a).unwrap();
    mark("B");
    let sidecar = notify_game_saved(&f.b).unwrap();
    let original = fs::read(&sidecar).unwrap();
    let host = active_script_host().unwrap();
    let b = f.b.to_str().unwrap().as_bytes();
    let malformed = [0xff_u8];
    for (ptr, len) in [
        (std::ptr::null(), 0),
        (std::ptr::null(), 1),
        (b.as_ptr(), 0),
        (malformed.as_ptr(), malformed.len()),
    ] {
        notify_game_loaded(&a).unwrap();
        assert_eq!(host.cosave_pairing(), fablex_sdk::PairingState::Paired);
        // SAFETY: Null and zero-length inputs are rejected without dereferencing.
        // The malformed UTF-8 slice is readable for its entire length.
        let status = unsafe { fablex_notify_game_loaded(ptr, len) };
        assert_eq!(status, FablexStatus::ErrInvalidArg.as_i32());
        assert_eq!(host.cosave_pairing(), fablex_sdk::PairingState::Fresh);
        assert!(host.cosave().lock().unwrap().is_empty());
        assert!(notify_game_saved(&f.b).is_err());
        assert_eq!(fs::read(&sidecar).unwrap(), original);
        // SAFETY: The path bytes remain alive for the entire call.
        let status = unsafe { fablex_notify_game_loaded(b.as_ptr(), b.len()) };
        assert_eq!(status, FablexStatus::Ok.as_i32());
        assert_eq!(host.cosave_pairing(), fablex_sdk::PairingState::Paired);
        assert_eq!(
            host.eval_json_in_mod("keeper", "slot", "return fablex.cosave.get('slot')")
                .unwrap(),
            serde_json::json!("B")
        );
    }
    let resumed = f.saves.join("resumed.sav");
    notify_game_saving(&resumed).unwrap();
    fs::write(&resumed, b"resumed").unwrap();
    assert!(notify_game_saved(&resumed).unwrap().is_file());
}

#[cfg(windows)]
fn unreadable_game_file_pauses_writes(f: Fixture) {
    use std::os::windows::fs::OpenOptionsExt;
    mark("original");
    let sidecar = notify_game_saved(&f.b).unwrap();
    let original = fs::read(&sidecar).unwrap();
    shutdown_runtime();
    fs::write(
        f.mods.join("_config/fablex.toml"),
        format!(
            "[core]\nruntime = '{}'\n[cosave]\non_unpaired = 'start_empty'\n",
            f.core
        ),
    )
    .unwrap();
    bootstrap_runtime_with_dir(Some(&f.mods)).unwrap();
    assert_running_core(f.core);
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&f.b)
        .unwrap();
    assert!(f.b.is_file());
    assert!(notify_game_loaded(&f.b)
        .unwrap_err()
        .contains("Unable to read"));
    drop(held);
    let host = active_script_host().unwrap();
    assert_eq!(host.cosave_pairing(), fablex_sdk::PairingState::Fresh);
    assert!(host.cosave().lock().unwrap().is_empty());
    assert!(notify_game_saving(&f.b).is_err());
    assert!(notify_game_saved(&f.b).is_err());
    assert_eq!(fs::read(&sidecar).unwrap(), original);
    notify_game_loaded(&f.b).unwrap();
    assert_eq!(host.cosave_pairing(), fablex_sdk::PairingState::Paired);
}

fn overlapping_inventory(f: Fixture) {
    let Fixture {
        saves,
        inventory,
        item,
        ..
    } = f;
    *inventory.0.lock().unwrap() = vec![item.clone()];
    // Two overlapping saves share one inventory strip, whichever finishes first.
    for reverse in [false, true] {
        let mut slots = [
            saves.join(format!("left_{reverse}.sav")),
            saves.join(format!("right_{reverse}.sav")),
        ];
        for slot in &slots {
            let pending = notify_game_saving(slot).unwrap();
            assert_eq!(
                CoSaveStore::load_from_file(&pending)
                    .unwrap()
                    .isolated_mod_items()["keeper:token"],
                3
            );
            fs::write(slot, b"overlapping write").unwrap();
        }
        if reverse {
            slots.reverse();
        }
        for (index, slot) in slots.iter().enumerate() {
            let completed = notify_game_saved(slot).unwrap();
            assert_eq!(
                CoSaveStore::load_from_file(&completed)
                    .unwrap()
                    .isolated_mod_items()["keeper:token"],
                3
            );
            if index == 0 {
                assert!(inventory.list_mod_content().unwrap().is_empty());
            }
        }
        assert_eq!(
            inventory.list_mod_content().unwrap(),
            std::slice::from_ref(&item)
        );
    }
    // A failed snapshot cannot strand stripped items.
    let bad = saves.join("blocked.sav");
    fs::create_dir(pending_cosave_path_for_save(&bad)).unwrap();
    assert!(notify_game_saving(&bad).is_err());
    assert_eq!(inventory.list_mod_content().unwrap(), [item]);
}

fn crash_recovery(f: Fixture) {
    let Fixture {
        saves,
        b,
        mods,
        core,
        ..
    } = f;
    // An external replacement must survive an older transaction and its retries.
    let replaced = saves.join("replaced.sav");
    notify_game_saving(&replaced).unwrap();
    fs::write(&replaced, b"retired").unwrap();
    notify_game_loaded(&b).unwrap();
    let destination = cosave_path_for_save(&replaced);
    let newer = replacement();
    newer.save_to_file(&destination).unwrap();
    let expected = fs::read(&destination).unwrap();
    assert!(notify_game_saved(&replaced).is_err());
    notify_game_saved(&replaced).unwrap();
    assert_eq!(fs::read(&destination).unwrap(), expected);
    assert_eq!(callbacks(), serde_json::json!(0));
    // A valid header is insufficient to adopt a damaged body, both on load
    // and when the boot scan later finds the same pending file.
    let damaged = saves.join("damaged.sav");
    fs::write(&damaged, b"old pair").unwrap();
    let sidecar = notify_game_saved(&damaged).unwrap();
    let original = fs::read(&sidecar).unwrap();
    let pending = notify_game_saving(&damaged).unwrap();
    fs::write(&damaged, b"new save").unwrap();
    let mut bytes = fs::read(&pending).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&pending, bytes).unwrap();
    notify_game_loaded(&damaged).unwrap();
    assert_eq!(fs::read(&sidecar).unwrap(), original);

    // Files that differ only in their extension have a co-save each. Neither a
    // late completion nor a load of the backup touches the capture of the slot.
    let slot = saves.join("twice.sav");
    let backup = slot.with_extension("bak");
    let captured_slot = notify_game_saving(&slot).unwrap();
    fs::write(&slot, b"main slot").unwrap();
    fs::write(&backup, b"other slot").unwrap();
    let other = notify_game_saved(&backup).unwrap();
    assert_eq!(other, cosave_path_for_save(&backup));
    let of_backup = fs::read(&other).unwrap();
    notify_game_loaded(&backup).unwrap();
    assert!(captured_slot.is_file());
    assert!(!cosave_path_for_save(&slot).exists());

    // Simulate a crash before a cancelled save changes the game file.
    let cancelled = saves.join("cancelled.sav");
    fs::write(&cancelled, b"unchanged").unwrap();
    notify_game_saved(&cancelled).unwrap();
    let leftover = notify_game_saving(&cancelled).unwrap();
    let captured = fs::read(&leftover).unwrap();
    restart_with_scan(&mods, core, &saves);
    assert_eq!(fs::read(&sidecar).unwrap(), original);
    assert_eq!(fs::read(cosave_path_for_save(&replaced)).unwrap(), expected);
    assert!(!leftover.exists());
    assert_eq!(
        fs::read(leftover.with_extension("pending.unread")).unwrap(),
        captured
    );
    fs::write(&cancelled, b"fresh after-only save").unwrap();
    let fresh = notify_game_saved(&cancelled).unwrap();
    assert_eq!(
        CoSaveStore::load_from_file(&fresh).unwrap().save_hash(),
        Some(fablex_sdk::hash_file_sha256(&cancelled).unwrap())
    );
    // The start-up scan bound the capture to its own save.
    assert!(!captured_slot.exists());
    let bound = CoSaveStore::load_from_file(&cosave_path_for_save(&slot)).unwrap();
    let hash = fablex_sdk::hash_file_sha256(&slot).unwrap();
    assert_eq!(bound.save_hash(), Some(hash));
    assert_eq!(fs::read(&other).unwrap(), of_backup);
}

fn restart_with_scan(mods: &std::path::Path, core: &str, saves: &std::path::Path) {
    shutdown_runtime();

    fs::write(
        mods.join("_config/fablex.toml"),
        format!(
            "[core]\nruntime = \"{core}\"\n[lifecycle]\nsave_dir = '{}'\n",
            saves.display()
        ),
    )
    .unwrap();
    bootstrap_runtime_with_dir(Some(mods)).unwrap();
    assert_running_core(core);

    fablex_bridge_api::level0_save_observer().set_save_dir(None);
}

fn unchanged_load_retires_cancelled_save(f: Fixture) {
    let slot = f.saves.join("paired.sav");
    fs::write(&slot, b"paired").unwrap();
    mark("paired");
    let destination = notify_game_saved(&slot).unwrap();
    let original = fs::read(&destination).unwrap();
    mark("cancelled");
    let pending = notify_game_saving(&slot).unwrap();
    notify_game_loaded(&slot).unwrap();
    assert!(!pending.exists());
    assert_eq!(fs::read(&destination).unwrap(), original);
    fs::write(&slot, b"later save").unwrap();
    mark("later");
    notify_game_saved(&slot).unwrap();
    let later = fs::read(&destination).unwrap();
    assert_ne!(later, original);
    let store = CoSaveStore::load_from_file(&destination).unwrap();
    assert_eq!(
        store
            .scoped("keeper")
            .unwrap()
            .get_json::<String>("slot")
            .unwrap()
            .as_deref(),
        Some("later")
    );

    // Restart after the game bytes change but before an after-only notification.
    mark("also cancelled");
    notify_game_saving(&slot).unwrap();
    notify_game_loaded(&slot).unwrap();
    fs::write(&slot, b"another write").unwrap();
    restart_with_scan(&f.mods, f.core, &f.saves);
    assert_eq!(fs::read(&destination).unwrap(), later);
    assert!(!pending.exists());
}

fn failed_notice_preserves_retired_snapshot(f: Fixture) {
    for direct in [false, true] {
        let a = f.saves.join(format!("retired_{direct}.sav"));
        mark("outgoing");
        notify_game_saving(&a).unwrap();
        fs::write(&a, b"finished in old world").unwrap();
        notify_game_loaded(&f.b).unwrap();
        mark("incoming");
        crate::lifecycle::queue_failed_save_for_test(a.clone());
        if direct {
            let c = f.saves.join("third.sav");
            fs::write(&c, b"third world").unwrap();
            notify_game_loaded(&c).unwrap();
        } else {
            tick();
        }
        let sidecar = notify_game_saved(&a).unwrap();
        let store = CoSaveStore::load_from_file(&sidecar).unwrap();
        assert_eq!(
            store
                .scoped("keeper")
                .unwrap()
                .get_json::<String>("slot")
                .unwrap()
                .as_deref(),
            Some("outgoing")
        );
        assert_eq!(
            store.save_hash(),
            Some(fablex_sdk::hash_file_sha256(&a).unwrap())
        );
        assert_eq!(callbacks(), serde_json::json!(0));
    }
}

fn shutdown_drops_session_notices(f: Fixture) {
    let a = f.saves.join("previous.sav");
    fs::write(&a, b"previous session").unwrap();
    tick();
    push_event(LifecycleEvent {
        kind: LifecycleKind::Loaded,
        path: Some(a),
    });
    crate::lifecycle::queue_failed_save_for_test(f.b.clone());
    shutdown_runtime();
    bootstrap_runtime_with_dir(Some(&f.mods)).unwrap();
    assert_running_core(f.core);
    assert!(!crate::lifecycle::has_queued_load());
    mark("current");
    let pending = notify_game_saving(&f.b).unwrap();
    tick();
    assert!(pending.is_file());
    fs::write(&f.b, b"current session").unwrap();
    let sidecar = notify_game_saved(&f.b).unwrap();
    let store = CoSaveStore::load_from_file(&sidecar).unwrap();
    assert_eq!(
        store
            .scoped("keeper")
            .unwrap()
            .get_json::<String>("slot")
            .unwrap()
            .as_deref(),
        Some("current")
    );
    assert_eq!(callbacks(), serde_json::json!(1));
}

fn queued_load_suppresses_inventory_restore(f: Fixture) {
    for failed in [true, false] {
        notify_game_loaded(&f.b).unwrap();
        let slot = f.saves.join(format!("queued_{failed}.sav"));
        *f.inventory.0.lock().unwrap() = vec![f.item.clone()];
        mark("outgoing");
        let pending = notify_game_saving(&slot).unwrap();
        assert!(f.inventory.list_mod_content().unwrap().is_empty());
        let incoming = PersistedModItem {
            id: "keeper:incoming".into(),
            count: 9,
        };
        *f.inventory.0.lock().unwrap() = vec![incoming.clone()];
        if failed {
            crate::lifecycle::queue_failed_save_for_test(slot.clone());
        } else {
            fs::write(&slot, b"saved").unwrap();
            push_event(LifecycleEvent {
                kind: LifecycleKind::Saved,
                path: Some(slot.clone()),
            });
        }
        push_event(LifecycleEvent {
            kind: LifecycleKind::Loaded,
            path: None,
        });
        tick();
        assert_eq!(f.inventory.list_mod_content().unwrap(), [incoming]);
        assert_eq!(callbacks(), serde_json::json!(0));
        assert!(!pending.exists());
        let sidecar = cosave_path_for_save(&slot);
        if failed {
            assert!(!sidecar.exists());
        } else {
            let store = CoSaveStore::load_from_file(&sidecar).unwrap();
            assert_eq!(store.isolated_mod_items()["keeper:token"], 3);
            let view = store.scoped("keeper").unwrap();
            assert!(view.get("callback").unwrap().is_none());
            assert_eq!(
                view.actor(77)
                    .unwrap()
                    .get_json::<String>("slot")
                    .unwrap()
                    .as_deref(),
                Some("outgoing")
            );
        }
    }
}

fn queued_saves_use_only_the_current_world(f: Fixture) {
    let captured = f.saves.join("captured.sav");
    let skipped = f.saves.join("skipped.sav");
    let current = f.saves.join("current.sav");
    mark("outgoing");
    notify_game_saving(&captured).unwrap();
    fs::write(&captured, b"captured").unwrap();
    fs::write(&skipped, b"uncaptured").unwrap();
    let previous = cosave_path_for_save(&skipped);
    replacement().save_to_file(&previous).unwrap();
    let original = fs::read(&previous).unwrap();

    for (kind, path) in [
        (LifecycleKind::Saved, &captured),
        (LifecycleKind::Loaded, &f.b),
        (LifecycleKind::Saved, &skipped),
        (LifecycleKind::Loaded, &f.b),
    ] {
        push_event(LifecycleEvent {
            kind,
            path: Some(path.clone()),
        });
    }
    tick();
    assert_eq!(callbacks(), serde_json::json!(0));
    assert_eq!(fs::read(&previous).unwrap(), original);
    let store = CoSaveStore::load_from_file(&cosave_path_for_save(&captured)).unwrap();
    assert_eq!(
        store
            .scoped("keeper")
            .unwrap()
            .actor(77)
            .unwrap()
            .get_json::<String>("slot")
            .unwrap()
            .as_deref(),
        Some("outgoing")
    );

    fs::write(&current, b"current world").unwrap();
    push_event(LifecycleEvent {
        kind: LifecycleKind::Loaded,
        path: Some(f.b),
    });
    push_event(LifecycleEvent {
        kind: LifecycleKind::Saved,
        path: Some(current.clone()),
    });
    tick();
    assert_eq!(callbacks(), serde_json::json!(1));
    let store = CoSaveStore::load_from_file(&cosave_path_for_save(&current)).unwrap();
    assert_eq!(
        store
            .scoped("keeper")
            .unwrap()
            .get_json::<usize>("callback")
            .unwrap(),
        Some(1)
    );
}
