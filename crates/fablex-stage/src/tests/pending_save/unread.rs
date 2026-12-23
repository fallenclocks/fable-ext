//! An empty session after a failed load must not destroy recovery data.
use super::*;

fn seed(f: &Fixture) -> PathBuf {
    notify_game_loaded(&f.b).unwrap();
    mark("original");
    let sidecar = notify_game_saved(&f.b).unwrap();
    let header = CoSaveStore::read_header_from_file(&sidecar).unwrap();
    assert_eq!(
        header.save_hash,
        Some(fablex_sdk::hash_file_sha256(&f.b).unwrap())
    );
    sidecar
}

fn load_error(f: &Fixture) -> serde_json::Value {
    crate::runtime_log::flush_active();
    fs::read_to_string(f.mods.join("_runtime/logs/fablex.jsonl"))
        .unwrap()
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|line| line["code"] == "FX-E403")
        .expect("failed load must report FX-E403")
}

fn unread(f: Fixture, captured: bool) {
    let sidecar = seed(&f);
    let original = fs::read(&sidecar).unwrap();
    let backup = sidecar.with_extension("fablex.unread");
    runtime::FAIL_BACKUPS.set(true);
    fs::create_dir(f.saves.join("sub")).unwrap();
    runtime::FAILED_BODY_READS.set(4);
    notify_game_loaded(&f.saves.join("sub/../b.sav")).unwrap();
    assert_eq!(runtime::FAILED_BODY_READS.get(), 0);
    assert!(load_error(&f)["moved_to"].is_null());

    mark("replacement");
    let before = callbacks();
    if captured {
        assert!(notify_game_saving(&f.b).unwrap_err().contains("backup"));
        assert!(!pending_cosave_path_for_save(&f.b).exists());
    }
    fs::write(&f.b, b"changed world").unwrap();
    let result = notify_game_saved(&f.b);
    assert!(!backup.exists());
    assert_eq!(fs::read(&sidecar).unwrap(), original);
    assert_eq!(callbacks(), before);
    let error = result.unwrap_err();
    assert!(
        error.contains("unread")
            || error.contains("backup")
            || (captured && error.contains("capture failed")),
        "{error}"
    );

    let other = f.saves.join("other.sav");
    fs::write(&other, b"another world").unwrap();
    let written = notify_game_saved(&other).unwrap();
    CoSaveStore::load_from_file(&written).unwrap();
    notify_game_loaded(&other).unwrap();
    mark("incoming");
    let before = callbacks();
    runtime::FAIL_BACKUPS.set(false);
    notify_game_saved(&f.b).unwrap();
    assert_eq!(callbacks(), before);
    assert_eq!(fs::read(&sidecar).unwrap(), original);

    // Only a new transaction or changed digest permits another completion.
    if captured {
        notify_game_saving(&f.b).unwrap();
    }
    fs::write(&f.b, b"retried world").unwrap();
    notify_game_saved(&f.b).unwrap();
    assert_eq!(fs::read(&backup).unwrap(), original);
    CoSaveStore::load_from_file(&sidecar).unwrap();
}

enum Rejection {
    Backup,
    Inventory,
    Observer,
}

fn delayed_unread(f: Fixture, reason: Rejection) {
    let sidecar = seed(&f);
    let original = fs::read(&sidecar).unwrap();
    let backup = sidecar.with_extension("fablex.unread");
    runtime::FAIL_BACKUPS.set(true);
    runtime::FAILED_BODY_READS.set(4);
    notify_game_loaded(&f.b).unwrap();
    let other = f.saves.join("other.sav");
    fs::write(&other, b"other world").unwrap();
    let before = callbacks();
    if matches!(reason, Rejection::Backup) {
        assert!(notify_game_saving(&f.b).unwrap_err().contains("backup"));
        fs::write(&f.b, b"late game write").unwrap();
        notify_game_loaded(&other).unwrap();
        runtime::FAIL_BACKUPS.set(false);
    } else {
        let mut incoming = CoSaveStore::new();
        incoming.set_save_hash(Some(fablex_sdk::hash_file_sha256(&other).unwrap()));
        incoming.set_isolated_mod_items(&[(f.item.id.clone(), f.item.count)].into());
        incoming
            .save_to_file(&cosave_path_for_save(&other))
            .unwrap();
        let bridge = Arc::new(FallibleInventory {
            live: f.inventory.clone(),
            mode: Mutex::new(InventoryMode::RestoreError),
            store: active_script_host().unwrap().cosave().clone(),
        });
        runtime::lock_runtime().as_mut().unwrap().test_persistence = Some(bridge.clone());
        assert!(notify_game_loaded(&other).is_err());
        runtime::FAIL_BACKUPS.set(false);
        *f.inventory.0.lock().unwrap() = vec![f.item.clone()];
        if matches!(reason, Rejection::Observer) {
            let observer = fablex_bridge_api::level0_save_observer();
            observer.set_save_dir(Some(&f.saves));
            assert!(observer.observe_path(&f.b, true).is_some());
            fs::write(&f.b, b"untrusted game write").unwrap();
            tick();
            observer.set_save_dir(None);
        } else {
            assert!(notify_game_saving(&f.b).unwrap_err().contains("inventory"));
            fs::write(&f.b, b"untrusted game write").unwrap();
        }
        assert_eq!(
            f.inventory.list_mod_content().unwrap(),
            std::slice::from_ref(&f.item)
        );
        *bridge.mode.lock().unwrap() = InventoryMode::Complete;
        notify_game_loaded(&other).unwrap();
    }
    mark("incoming");
    fs::create_dir(f.saves.join("alias")).unwrap();
    notify_game_saved(&f.saves.join("alias/../b.sav")).unwrap();
    assert_eq!(callbacks(), before);
    assert_eq!(fs::read(&sidecar).unwrap(), original);
    assert!(!backup.exists());
    assert!(!pending_cosave_path_for_save(&f.b).exists());
    notify_game_saving(&f.b).unwrap();
    fs::write(&f.b, b"intentional new capture").unwrap();
    notify_game_saved(&f.b).unwrap();
    assert_eq!(fs::read(&backup).unwrap(), original);
    assert_eq!(callbacks().as_u64().unwrap(), before.as_u64().unwrap() + 1);
}

fn ambiguous_recovery(f: Fixture) {
    let sidecar = seed(&f);
    let original = fs::read(&sidecar).unwrap();
    let pending = notify_game_saving(&f.b).unwrap();
    let snapshot = fs::read(&pending).unwrap();
    shutdown_runtime();
    fs::write(
        f.mods.join("_runtime/recovery_boundary.json"),
        serde_json::json!({"cutoff_ms": fablex_sdk::unix_now_ms(), "recovery_open": false})
            .to_string(),
    )
    .unwrap();
    restart_with_scan(&f.mods, f.core, &f.saves);
    let other = f.saves.join("other.sav");
    fs::write(&other, b"other world").unwrap();
    let trusted = f.saves.join("trusted.sav");
    mark("outgoing");
    notify_game_saving(&trusted).unwrap();
    let observer = fablex_bridge_api::level0_save_observer();
    observer.set_save_dir(Some(&f.saves));
    for path in [&f.b, &trusted] {
        assert!(observer.observe_path(path, true).is_some());
    }
    fs::write(&f.b, b"ambiguous game write").unwrap();
    fs::write(&trusted, b"trusted game write").unwrap();
    push_event(LifecycleEvent {
        kind: LifecycleKind::Loaded,
        path: Some(other),
    });
    tick();
    observer.set_save_dir(None);
    assert_eq!(fs::read(&pending).unwrap(), snapshot);
    fs::rename(&pending, f.saves.join("archive")).unwrap();
    mark("incoming");
    let before = callbacks();
    notify_game_saved(&f.b).unwrap();
    assert_eq!(fs::read(&sidecar).unwrap(), original);
    let bound = notify_game_saved(&trusted).unwrap();
    assert_eq!(
        CoSaveStore::load_from_file(&bound)
            .unwrap()
            .scoped("keeper")
            .unwrap()
            .get_json::<String>("slot")
            .unwrap()
            .as_deref(),
        Some("outgoing")
    );
    assert_eq!(callbacks(), before);
}

fn corrupt(f: Fixture, body: bool) {
    let sidecar = seed(&f);
    let mut damaged = fs::read(&sidecar).unwrap();
    if body {
        *damaged.last_mut().unwrap() ^= 1;
        CoSaveStore::read_header_from_bytes(&damaged).unwrap();
    } else {
        damaged[0] ^= 1;
        assert!(CoSaveStore::read_header_from_bytes(&damaged).is_err());
    }
    fs::write(&sidecar, &damaged).unwrap();
    assert!(CoSaveStore::load_from_file(&sidecar).is_err());
    let backup = sidecar.with_extension("fablex.corrupt");
    runtime::FAIL_BACKUPS.set(true);
    notify_game_loaded(&f.b).unwrap();
    let line = load_error(&f);
    assert!(line["moved_to"].is_null(), "{line}");
    assert!(
        !line["message"].as_str().unwrap().contains("moved aside"),
        "{line}"
    );
    assert!(!backup.exists());
    assert_eq!(fs::read(&sidecar).unwrap(), damaged);
    fs::write(&f.b, b"changed world").unwrap();
    assert!(notify_game_saved(&f.b).is_err());
    assert_eq!(fs::read(&sidecar).unwrap(), damaged);
    runtime::FAIL_BACKUPS.set(false);
    fs::write(&f.b, b"retried after corruption").unwrap();
    notify_game_saved(&f.b).unwrap();
    assert_eq!(fs::read(&backup).unwrap(), damaged);
    CoSaveStore::load_from_file(&sidecar).unwrap();
}

/// A second and a third damaged or unreadable file in one slot get a number, and saving goes on.
fn backups_are_numbered(f: Fixture) {
    let sidecar = seed(&f);
    let kept = |kind: &str, n: usize| {
        let name = fablex_sdk::numbered_backup_names(&sidecar, kind).nth(n);
        fs::read(name.unwrap()).ok()
    };
    // Something else in the way must not stop it either.
    fs::create_dir(sidecar.with_extension("fablex.corrupt")).unwrap();
    for n in 1..4_usize {
        let damaged = format!("damaged {n}");
        fs::write(&sidecar, &damaged).unwrap();
        notify_game_loaded(&f.b).unwrap();
        let moved_to = load_error(&f)["moved_to"].as_str().unwrap().to_owned();
        assert_eq!(fs::read(moved_to).unwrap(), damaged.as_bytes());
        assert_eq!(kept("fablex.corrupt", n).unwrap(), damaged.as_bytes());
        fs::write(&f.b, format!("world {n}")).unwrap();
        notify_game_saved(&f.b).unwrap();
        CoSaveStore::load_from_file(&sidecar).unwrap();
    }
    assert!(sidecar.with_file_name("b.sav.4.fablex.corrupt").is_file());

    for n in 0..3_usize {
        let original = fs::read(&sidecar).unwrap();
        // The second load fails for the same file, which is kept once.
        for _ in 0..2 {
            runtime::FAILED_BODY_READS.set(4);
            notify_game_loaded(&f.b).unwrap();
            notify_game_saving(&f.b).unwrap();
        }
        fs::write(&f.b, format!("later world {n}")).unwrap();
        notify_game_saved(&f.b).unwrap();
        assert_eq!(kept("fablex.unread", n).unwrap(), original);
        assert!(kept("fablex.unread", n + 1).is_none());
        CoSaveStore::load_from_file(&sidecar).unwrap();
    }
}

fn successful_backup(f: Fixture) {
    let sidecar = seed(&f);
    let original = fs::read(&sidecar).unwrap();
    runtime::FAILED_BODY_READS.set(4);
    notify_game_loaded(&f.b).unwrap();
    notify_game_saving(&f.b).unwrap();
    // A cancelled save must still have its old pair.
    notify_game_saved(&f.b).unwrap();
    assert_eq!(fs::read(&sidecar).unwrap(), original);
    fs::write(&f.b, b"later world").unwrap();
    notify_game_saved(&f.b).unwrap();
    assert_eq!(
        fs::read(sidecar.with_extension("fablex.unread")).unwrap(),
        original
    );
    assert_ne!(fs::read(&sidecar).unwrap(), original);
}

fn interrupted_destination(f: Fixture, scan: bool) {
    let sidecar = seed(&f);
    let pending = notify_game_saving(&f.b).unwrap();
    let captured = fs::read(&pending).unwrap();
    fs::write(&f.b, b"changed game digest").unwrap();
    let mut damaged = fs::read(&sidecar).unwrap();
    *damaged.last_mut().unwrap() ^= 1;
    fs::write(&sidecar, &damaged).unwrap();
    CoSaveStore::read_header_from_file(&sidecar).unwrap();

    shutdown_runtime();
    let mut config = format!(
        "[core]\nruntime = '{}'\n[cosave]\non_unpaired = 'start_empty'\n",
        f.core
    );
    if scan {
        config.push_str(&format!(
            "[lifecycle]\nsave_dir = '{}'\n",
            f.saves.display()
        ));
    }
    fs::write(f.mods.join("_config/fablex.toml"), config).unwrap();
    bootstrap_runtime_with_dir(Some(&f.mods)).unwrap();
    assert_running_core(f.core);
    fablex_bridge_api::level0_save_observer().set_save_dir(None);
    notify_game_loaded(&f.b).unwrap();
    assert!(load_error(&f)["message"]
        .as_str()
        .unwrap()
        .contains("destination"));
    // Until the next save, repairing the destination can still bring the snapshot back.
    assert_eq!(fs::read(&pending).unwrap(), captured);
    assert_eq!(fs::read(&sidecar).unwrap(), damaged);
    notify_game_saving(&f.b).unwrap();
    fs::write(&f.b, b"later game digest").unwrap();
    notify_game_saved(&f.b).unwrap();
    assert_eq!(
        fs::read(pending.with_extension("pending.unread")).unwrap(),
        captured
    );
    assert_eq!(
        fs::read(sidecar.with_extension("fablex.corrupt")).unwrap(),
        damaged
    );
}

fn replaced_during_retry(f: Fixture) {
    let sidecar = seed(&f);
    let selected = CoSaveStore::read_header_from_file(&sidecar).unwrap();
    runtime::FAILED_BODY_READS.set(1);
    runtime::BEFORE_BODY_RETRY.set(Some(|path| {
        let mut other = CoSaveStore::load_from_file(path).unwrap();
        other
            .scoped_mut("keeper")
            .unwrap()
            .set_json("slot", &"incoming")
            .unwrap();
        other.set_isolated_mod_items(&[("keeper:token".to_owned(), 7)].into());
        other.save_to_file(path).unwrap();
    }));
    notify_game_loaded(&f.b).unwrap();
    assert!(runtime::BEFORE_BODY_RETRY.get().is_none());
    let (actual, other) = CoSaveStore::load_from_file_with_header(&sidecar).unwrap();
    assert_eq!(actual.save_hash, selected.save_hash);
    assert_eq!(actual.checkpoint, selected.checkpoint);
    assert_ne!(actual.body_crc32, selected.body_crc32);
    assert_eq!(other.isolated_mod_items()["keeper:token"], 7);
    assert!(f.inventory.list_mod_content().unwrap().is_empty());
    let host = active_script_host().unwrap();
    assert_eq!(
        host.eval_json_in_mod("keeper", "pair", "return fablex.cosave.pairing()")
            .unwrap(),
        serde_json::json!("fresh")
    );
    assert!(host
        .cosave()
        .lock()
        .unwrap()
        .scoped("keeper")
        .unwrap()
        .get("slot")
        .unwrap()
        .is_none());
    assert!(load_error(&f)["message"]
        .as_str()
        .unwrap()
        .contains("changed"));
    assert!(!sidecar.with_extension("fablex.corrupt").exists());
    let replacement = fs::read(&sidecar).unwrap();
    fs::write(&f.b, b"later save").unwrap();
    notify_game_saved(&f.b).unwrap();
    assert_eq!(
        fs::read(sidecar.with_extension("fablex.unread")).unwrap(),
        replacement
    );
}

fn retirement_without_links(f: Fixture) {
    let sidecar = seed(&f);
    let original = fs::read(&sidecar).unwrap();
    let pending = notify_game_saving(&f.b).unwrap();
    let snapshot = fs::read(&pending).unwrap();
    let backup = pending.with_extension("pending.unread");
    runtime::FAIL_NEXT_BACKUP_LINK.set(true);
    restart_with_scan(&f.mods, f.core, &f.saves);
    assert!(!runtime::FAIL_NEXT_BACKUP_LINK.get());
    assert!(!pending.exists());
    assert_eq!(fs::read(&backup).unwrap(), snapshot);
    fs::write(&f.b, b"later game digest").unwrap();
    restart_with_scan(&f.mods, f.core, &f.saves);
    notify_game_loaded(&f.b).unwrap();
    assert_eq!(fs::read(&sidecar).unwrap(), original);
    assert_eq!(fs::read(&backup).unwrap(), snapshot);
}

fn replaced_after_sync(f: Fixture) {
    seed(&f);
    let pending = notify_game_saving(&f.b).unwrap();
    let snapshot = fs::read(&pending).unwrap();
    let backup = pending.with_extension("pending.unread");
    let mut replacement = snapshot.clone();
    *replacement.last_mut().unwrap() ^= 1;
    runtime::FAIL_NEXT_BACKUP_LINK.set(true);
    runtime::AFTER_PENDING_SYNC.set(Some(|kept| {
        let mut other = fs::read(kept).unwrap();
        *other.last_mut().unwrap() ^= 1;
        fs::remove_file(kept).unwrap();
        fs::write(kept, other).unwrap();
    }));
    restart_with_scan(&f.mods, f.core, &f.saves);
    assert!(runtime::AFTER_PENDING_SYNC.get().is_none());
    assert_eq!(fs::read(&pending).unwrap(), snapshot);
    assert_eq!(fs::read(&backup).unwrap(), replacement);
}

/// The second name for the leftovers of one slot.
fn second_archive(pending: &std::path::Path) -> PathBuf {
    let slot = pending.with_extension("").with_extension("");
    slot.with_extension("sav.2.fablex.pending.unread")
}

/// Whether the earlier move had got as far as this snapshot cannot be told from a damaged archive,
/// so the snapshot is not bound. It must not stand in the way of later saves either.
fn blocked_retirement(f: Fixture) {
    let sidecar = seed(&f);
    let original = fs::read(&sidecar).unwrap();
    let pending = notify_game_saving(&f.b).unwrap();
    let snapshot = fs::read(&pending).unwrap();
    let older = pending.with_extension("pending.unread");
    fs::write(&older, b"older recovery").unwrap();
    restart_with_scan(&f.mods, f.core, &f.saves);
    assert!(!pending.exists());
    assert_eq!(fs::read(second_archive(&pending)).unwrap(), snapshot);

    // The new digest is still within the adoption window. Neither a boot
    // scan nor a later load may bind the cancelled snapshot to this write.
    fs::write(&f.b, b"later game digest").unwrap();
    restart_with_scan(&f.mods, f.core, &f.saves);
    notify_game_loaded(&f.b).unwrap();
    assert_eq!(fs::read(&sidecar).unwrap(), original);
    assert_eq!(fs::read(&older).unwrap(), b"older recovery");
    save_again(&f, b"after the collision");
}

/// Saves the slot and expects its co-save to belong to the new game save.
fn save_again(f: &Fixture, game: &[u8]) {
    notify_game_saving(&f.b).unwrap();
    fs::write(&f.b, game).unwrap();
    let sidecar = notify_game_saved(&f.b).unwrap();
    assert_eq!(
        CoSaveStore::load_from_file(&sidecar).unwrap().save_hash(),
        Some(fablex_sdk::hash_file_sha256(&f.b).unwrap())
    );
}

/// Each crash before the game touched its save leaves a snapshot behind. None of them may stop the
/// slot from being saved, and each stays available.
fn crashes_do_not_block_a_slot(f: Fixture) {
    let pending = seed(&f).with_extension("fablex.pending");
    let mut snapshots = Vec::new();
    for round in 0_u8..3 {
        // A healthy start, so that the boot-loop guard stays out of this.
        for _ in 0..crate::boot_state::BOOT_HEALTHY_FRAMES {
            tick();
        }
        assert_eq!(notify_game_saving(&f.b).unwrap(), pending);
        snapshots.push(fs::read(&pending).unwrap());
        restart_with_scan(&f.mods, f.core, &f.saves);
        assert!(!pending.exists());
        notify_game_loaded(&f.b).unwrap();
        save_again(&f, &[round; 64]);
    }
    let folder = fs::read_dir(pending.parent().unwrap()).unwrap();
    let mut kept: Vec<_> = folder
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().ends_with(".fablex.pending.unread"))
        .map(|path| fs::read(path).unwrap())
        .collect();
    kept.sort();
    snapshots.sort();
    assert_eq!(kept, snapshots);
}

/// A crash right after the game emptied its save leaves a snapshot and nothing to bind it to. It
/// must not wait there for the next save of the slot, which it knows nothing about.
fn empty_save_retires_the_snapshot(f: Fixture) {
    let sidecar = seed(&f);
    // An empty save of another slot has the same bytes.
    let other = f.saves.join("other.sav");
    fs::write(&other, b"").unwrap();
    notify_game_saved(&other).unwrap();
    let pending = notify_game_saving(&f.b).unwrap();
    let snapshot = fs::read(&pending).unwrap();
    fs::write(&f.b, b"").unwrap();
    restart_with_scan(&f.mods, f.core, &f.saves);
    assert!(!pending.exists());
    assert_eq!(
        fs::read(pending.with_extension("pending.unread")).unwrap(),
        snapshot
    );
    fs::write(&f.b, b"written without a snapshot").unwrap();
    restart_with_scan(&f.mods, f.core, &f.saves);
    notify_game_loaded(&f.b).unwrap();
    let hash = fablex_sdk::hash_file_sha256(&f.b).unwrap();
    assert_ne!(
        CoSaveStore::load_from_file(&sidecar).unwrap().save_hash(),
        Some(hash)
    );
}

enum Refusal {
    Saved,
    Loaded,
    Missing,
    MissingGame,
    PreRecovery,
}

fn archived_collision(f: Fixture, refusal: Refusal) {
    let observer = fablex_bridge_api::level0_save_observer();
    observer.set_save_dir(None);
    let a = f.saves.join("a.sav");
    fs::write(&a, b"world A original").unwrap();
    notify_game_loaded(&a).unwrap();
    mark("A");
    let sidecar = notify_game_saved(&a).unwrap();
    let original = fs::read(&sidecar).unwrap();
    let pending = notify_game_saving(&a).unwrap();
    let snapshot = fs::read(&pending).unwrap();
    fs::write(&a, b"world A interrupted").unwrap();
    let held = f.mods.join("held-game");
    match refusal {
        Refusal::Missing | Refusal::MissingGame => {
            fs::rename(&pending, f.mods.join("archived-pending")).unwrap();
            if matches!(refusal, Refusal::MissingGame) {
                fs::rename(&a, &held).unwrap();
            }
            tick();
        }
        Refusal::PreRecovery => {
            shutdown_runtime();
            fs::write(
                f.mods.join("_runtime/recovery_boundary.json"),
                serde_json::json!({"cutoff_ms": fablex_sdk::unix_now_ms(), "recovery_open": false})
                    .to_string(),
            )
            .unwrap();
            restart_with_scan(&f.mods, f.core, &f.saves);
            assert_eq!(fs::read(&pending).unwrap(), snapshot);
            fs::rename(&pending, f.mods.join("archived-pending")).unwrap();
        }
        Refusal::Saved | Refusal::Loaded => {
            let older = pending.with_extension("pending.unread");
            fs::write(&older, b"older recovery").unwrap();
            // No save_dir or boot scan. This operation is the first receipt for A.
            shutdown_runtime();
            bootstrap_runtime_with_dir(Some(&f.mods)).unwrap();
            assert_running_core(f.core);
            observer.set_save_dir(None);
            if matches!(refusal, Refusal::Loaded) {
                notify_game_loaded(&a).unwrap();
            } else {
                notify_game_saved(&a).unwrap();
            }
            assert!(!pending.exists());
            assert_eq!(fs::read(second_archive(&pending)).unwrap(), snapshot);
            assert_eq!(fs::read(&older).unwrap(), b"older recovery");
        }
    }
    notify_game_loaded(&f.b).unwrap();
    mark("B");
    if matches!(refusal, Refusal::MissingGame) {
        fs::rename(&held, &a).unwrap();
    }
    let before = callbacks().as_u64().unwrap();
    let observe_write = || {
        observer.set_save_dir(Some(&f.saves));
        assert!(observer.observe_path(&a, true).is_some());
        tick();
        observer.set_save_dir(None);
        tick();
        tick();
    };
    observe_write();
    let preserved = CoSaveStore::load_from_file(&sidecar).unwrap();
    assert_eq!(
        preserved
            .scoped("keeper")
            .unwrap()
            .get_json::<String>("slot")
            .unwrap()
            .as_deref(),
        Some("A")
    );
    assert_eq!(fs::read(&sidecar).unwrap(), original);
    assert_eq!(callbacks(), serde_json::json!(before));
    assert!(!pending.exists());

    fs::write(&a, b"intentional new world").unwrap();
    observe_write();
    assert_eq!(callbacks(), serde_json::json!(before + 1));
    assert!(!pending.exists());
    let written = CoSaveStore::load_from_file(&sidecar).unwrap();
    assert_eq!(
        written.save_hash(),
        Some(fablex_sdk::hash_file_sha256(&a).unwrap())
    );
    assert_eq!(
        written
            .scoped("keeper")
            .unwrap()
            .get_json::<String>("slot")
            .unwrap()
            .as_deref(),
        Some("B")
    );
}

fn blocked_observer(f: Fixture) {
    let sidecar = seed(&f);
    let original = fs::read(&sidecar).unwrap();
    runtime::FAIL_BACKUPS.set(true);
    runtime::FAILED_BODY_READS.set(4);
    notify_game_loaded(&f.b).unwrap();
    let observer = fablex_bridge_api::level0_save_observer();
    observer.set_save_dir(Some(&f.saves));
    assert!(observer.observe_path(&f.b, true).is_some());
    fs::write(&f.b, b"observed game digest").unwrap();
    tick();
    observer.set_save_dir(None);
    let other = f.saves.join("other.sav");
    fs::write(&other, b"another world").unwrap();
    notify_game_loaded(&other).unwrap();
    mark("incoming");
    runtime::FAIL_BACKUPS.set(false);
    let before = callbacks();
    notify_game_saved(&f.b).unwrap();
    assert_eq!(callbacks(), before);
    assert_eq!(fs::read(&sidecar).unwrap(), original);
}

macro_rules! recovery_cases {
    ($name:ident, $core:literal) => {
        mod $name {
            use super::*;

            #[test]
            fn archived_collision_after_saved() {
                run_isolated("collision_saved", || {
                    run_cases($core, &[|f| archived_collision(f, Refusal::Saved)])
                });
            }

            #[test]
            fn archived_collision_after_load() {
                run_isolated("collision_load", || {
                    run_cases($core, &[|f| archived_collision(f, Refusal::Loaded)])
                });
            }

            #[test]
            fn archived_collision_missing_game() {
                run_isolated("collision_missing_game", || {
                    run_cases($core, &[|f| archived_collision(f, Refusal::MissingGame)])
                });
            }

            #[test]
            fn archived_collision_after_reconciliation() {
                run_isolated("collision_reconcile", || {
                    run_cases(
                        $core,
                        &[
                            |f| archived_collision(f, Refusal::Missing),
                            |f| archived_collision(f, Refusal::PreRecovery),
                        ],
                    )
                });
            }

            #[test]
            fn recovery_and_inventory_guards() {
                run_isolated("guard_intersections", || {
                    run_cases(
                        $core,
                        &[
                            |f| delayed_unread(f, Rejection::Backup),
                            |f| delayed_unread(f, Rejection::Inventory),
                            |f| delayed_unread(f, Rejection::Observer),
                            ambiguous_recovery,
                        ],
                    )
                });
            }

            #[test]
            fn unresolved_snapshots() {
                run_isolated("unresolved", || {
                    run_cases(
                        $core,
                        &[
                            |f| interrupted_destination(f, false),
                            |f| interrupted_destination(f, true),
                            replaced_during_retry,
                            retirement_without_links,
                            replaced_after_sync,
                            blocked_retirement,
                            crashes_do_not_block_a_slot,
                            empty_save_retires_the_snapshot,
                            blocked_observer,
                        ],
                    )
                });
            }

            #[test]
            fn cancelled_then_saved() {
                run_isolated("cancelled", || {
                    run_cases($core, &[successful_backup, backups_are_numbered])
                });
            }

            #[test]
            fn direct_write() {
                run_isolated("direct", || run_cases($core, &[|f| unread(f, false)]));
            }

            #[test]
            fn captured_write() {
                run_isolated("captured", || run_cases($core, &[|f| unread(f, true)]));
            }

            #[test]
            fn corrupt_header() {
                run_isolated("header", || run_cases($core, &[|f| corrupt(f, false)]));
            }

            #[test]
            fn corrupt_body() {
                run_isolated("body", || run_cases($core, &[|f| corrupt(f, true)]));
            }
        }
    };
}

recovery_cases!(fablex_core, "fablex");
recovery_cases!(sledgehammer_core, "sledgehammer");
