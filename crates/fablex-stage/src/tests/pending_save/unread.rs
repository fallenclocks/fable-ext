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
    if captured {
        fs::write(&backup, b"earlier backup").unwrap();
    } else {
        fs::create_dir(&backup).unwrap();
    }
    fs::create_dir(f.saves.join("sub")).unwrap();
    runtime::FAILED_BODY_READS.set(4);
    notify_game_loaded(&f.saves.join("sub/../b.sav")).unwrap();
    assert_eq!(runtime::FAILED_BODY_READS.get(), 0);
    assert!(load_error(&f)["moved_to"].is_null());

    mark("replacement");
    let before = callbacks();
    if captured {
        assert!(notify_game_saving(&f.b).is_err());
        assert!(!pending_cosave_path_for_save(&f.b).exists());
    }
    fs::write(&f.b, b"changed world").unwrap();
    let result = notify_game_saved(&f.b);
    if captured {
        assert_eq!(fs::read(&backup).unwrap(), b"earlier backup");
    } else {
        assert!(backup.is_dir());
    }
    assert_eq!(fs::read(&sidecar).unwrap(), original);
    assert_eq!(callbacks(), before);
    let error = result.unwrap_err();
    assert!(
        error.contains("unread") || error.contains("backup"),
        "{error}"
    );

    let other = f.saves.join("other.sav");
    fs::write(&other, b"another world").unwrap();
    let written = notify_game_saved(&other).unwrap();
    CoSaveStore::load_from_file(&written).unwrap();
    notify_game_loaded(&other).unwrap();
    mark("incoming");
    let before = callbacks();
    fs::rename(&backup, f.saves.join("archived")).unwrap();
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
    if body {
        fs::write(&backup, b"older corruption").unwrap();
    } else {
        fs::create_dir(&backup).unwrap();
    }
    notify_game_loaded(&f.b).unwrap();
    let line = load_error(&f);
    assert!(line["moved_to"].is_null(), "{line}");
    assert!(
        !line["message"].as_str().unwrap().contains("moved aside"),
        "{line}"
    );
    if body {
        assert_eq!(fs::read(&backup).unwrap(), b"older corruption");
    }
    assert_eq!(fs::read(&sidecar).unwrap(), damaged);
    fs::write(&f.b, b"changed world").unwrap();
    assert!(notify_game_saved(&f.b).is_err());
    assert_eq!(fs::read(&sidecar).unwrap(), damaged);
    fs::rename(&backup, f.saves.join("archived")).unwrap();
    fs::write(&f.b, b"retried after corruption").unwrap();
    notify_game_saved(&f.b).unwrap();
    assert_eq!(fs::read(&backup).unwrap(), damaged);
    CoSaveStore::load_from_file(&sidecar).unwrap();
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
    fablex_bridge_api::level0_save_observer().set_save_dir(None);
    notify_game_loaded(&f.b).unwrap();
    assert!(load_error(&f)["message"]
        .as_str()
        .unwrap()
        .contains("destination"));
    assert!(notify_game_saving(&f.b).is_err());
    fs::write(&f.b, b"later game digest").unwrap();
    assert!(notify_game_saved(&f.b).is_err());
    assert_eq!(fs::read(&pending).unwrap(), captured);
    assert_eq!(fs::read(&sidecar).unwrap(), damaged);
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

fn blocked_retirement(f: Fixture) {
    let sidecar = seed(&f);
    let original = fs::read(&sidecar).unwrap();
    let pending = notify_game_saving(&f.b).unwrap();
    let snapshot = fs::read(&pending).unwrap();
    let older = pending.with_extension("pending.unread");
    fs::write(&older, b"older recovery").unwrap();
    restart_with_scan(&f.mods, f.core, &f.saves);
    assert!(load_error(&f)["message"]
        .as_str()
        .unwrap()
        .contains("archive both files together"));
    assert!(notify_game_saving(&f.b).is_err());
    let observer = fablex_bridge_api::level0_save_observer();
    observer.set_save_dir(Some(&f.saves));
    assert!(observer.observe_path(&f.b, true).is_some());
    fs::write(&f.b, b"later game digest").unwrap();
    tick();
    observer.set_save_dir(None);
    let line = load_error(&f);
    assert_eq!(line["path"], f.b.to_string_lossy().as_ref());
    assert!(line["message"].as_str().unwrap().contains("archive"));

    // The new digest is still within the adoption window. Neither a boot
    // scan nor a later load may bind the cancelled snapshot to this write.
    restart_with_scan(&f.mods, f.core, &f.saves);
    assert_eq!(fs::read(&sidecar).unwrap(), original);
    notify_game_loaded(&f.b).unwrap();
    let line = load_error(&f);
    assert_eq!(line["path"], pending.to_string_lossy().as_ref());
    assert!(line["message"]
        .as_str()
        .unwrap()
        .contains("archive both files together"));
    assert_eq!(fs::read(&sidecar).unwrap(), original);
    assert_eq!(fs::read(&pending).unwrap(), snapshot);
    assert_eq!(fs::read(&older).unwrap(), b"older recovery");
}

fn blocked_observer(f: Fixture) {
    let sidecar = seed(&f);
    let original = fs::read(&sidecar).unwrap();
    let backup = sidecar.with_extension("fablex.unread");
    fs::write(&backup, b"older recovery").unwrap();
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
    fs::rename(&backup, f.saves.join("archive")).unwrap();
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
                            blocked_observer,
                        ],
                    )
                });
            }

            #[test]
            fn cancelled_then_saved() {
                run_isolated("cancelled", || run_cases($core, &[successful_backup]));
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
