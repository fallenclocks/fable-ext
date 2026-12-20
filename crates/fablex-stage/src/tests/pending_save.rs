//! Exercise the public save lifecycle against both cores with a fresh install per scenario.
use super::*;
use crate::lifecycle::{push_event, LifecycleEvent, LifecycleKind};
use fablex_bridge_api::{BridgeResult, PersistedModItem, PersistenceBridge};
use fablex_sdk::{cosave_path_for_save, pending_cosave_path_for_save, CoSaveStore};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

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

fn check_pending_save_isolation(core: &'static str) {
    let cases: &[fn(Fixture)] = &[
        delayed_snapshot_and_fresh_reuse,
        replaced_live_files,
        after_only_receipts,
        callback_order,
        ambiguous_level_zero_batch,
        overlapping_inventory,
        crash_recovery,
    ];
    for case in cases {
        let tmp = tempdir().unwrap();
        let mods = tmp.path().join("FableExtMods");
        let saves = tmp.path().join("slots");
        fs::create_dir_all(mods.join("_config")).unwrap();
        fs::create_dir_all(&saves).unwrap();
        fs::write(
            mods.join("_config/fablex.toml"),
            format!("[core]\nruntime = \"{core}\"\n"),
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
        bootstrap_runtime_with_dir(Some(&mods)).unwrap();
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
    let item = PersistedModItem {
        id: "keeper:token".into(),
        count: 3,
    };
    let b = saves.join("b.sav");
    fs::write(&b, b"world b").unwrap();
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
        notify_game_saved(&a).unwrap();
        check_slot(&a, mode);
        assert_eq!(callbacks(), serde_json::json!(0));
        assert_eq!(host.cosave().lock().unwrap().to_bytes().unwrap(), before);
        assert_eq!(
            inventory.list_mod_content().unwrap().len(),
            usize::from(mode == "same")
        );
    }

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
    observer.set_save_dir(None);
    assert!(!pending_cosave_path_for_save(&c).exists());
    assert!(!cosave_path_for_save(&c).exists());
    assert_eq!(callbacks(), serde_json::json!(0));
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

    // Distinct game files can have the same sidecar. Neither a late
    // completion nor a load of the backup owns the original capture.
    let slot = saves.join("shared.sav");
    let backup = slot.with_extension("bak");
    let shared = notify_game_saving(&slot).unwrap();
    fs::write(&slot, b"main slot").unwrap();
    fs::write(&backup, b"other slot").unwrap();
    assert!(notify_game_saved(&backup).is_err());
    notify_game_loaded(&backup).unwrap();
    assert!(shared.is_file());
    assert!(!cosave_path_for_save(&backup).exists());

    // Simulate a crash before a cancelled save changes the game file.
    let cancelled = saves.join("cancelled.sav");
    fs::write(&cancelled, b"unchanged").unwrap();
    notify_game_saved(&cancelled).unwrap();
    let leftover = notify_game_saving(&cancelled).unwrap();
    let captured = fs::read(&leftover).unwrap();
    shutdown_runtime();

    fs::write(
        mods.join("_config/fablex.toml"),
        format!(
            "[core]\nruntime = \"{core}\"\n[lifecycle]\nsave_dir = '{}'\n",
            saves.display()
        ),
    )
    .unwrap();
    bootstrap_runtime_with_dir(Some(&mods)).unwrap();
    assert_eq!(fs::read(&sidecar).unwrap(), original);
    assert_eq!(fs::read(cosave_path_for_save(&replaced)).unwrap(), expected);
    fablex_bridge_api::level0_save_observer().set_save_dir(None);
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
    assert!(shared.is_file());
    assert!(!cosave_path_for_save(&backup).exists());
    notify_game_loaded(&backup).unwrap();
    assert!(shared.is_file());
    assert!(!cosave_path_for_save(&backup).exists());
}
