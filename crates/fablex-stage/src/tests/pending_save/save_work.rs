//! Hold loads and completions to the disk work their decision needs. Every hash of a game save
//! holds up the next lifecycle event, so each one must be able to change the outcome.
use super::*;
use crate::runtime::{SaveWork, DURING_SAVE_HASH, HASH_DELAY, SAVE_WORK};
use std::path::Path;
use std::time::{Duration, Instant};

const SIBLINGS: usize = 40;
const DELAY: Duration = Duration::from_millis(30);

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn seed_siblings(f: &Fixture) {
    for i in 0..SIBLINGS {
        let slot = f.saves.join(format!("other{i:02}.sav"));
        fs::write(&slot, format!("other world {i}")).unwrap();
        let mut store = replacement();
        store.set_save_hash(Some(fablex_sdk::hash_file_sha256(&slot).unwrap()));
        store.save_to_file(&cosave_path_for_save(&slot)).unwrap();
    }
}

/// A snapshot an earlier process left behind: on disk, unknown to this runtime.
fn leave_pending(slot: &Path, marker: &str) {
    let mut store = CoSaveStore::new();
    let mut keeper = store.scoped_mut("keeper").unwrap();
    keeper.set("marker", marker.as_bytes()).unwrap();
    store.ensure_lineage();
    store.set_written_unix_ms(now_ms());
    store.set_pending(true);
    store
        .save_to_file(&pending_cosave_path_for_save(slot))
        .unwrap();
}

/// Runs `action` with slow hashes and returns the work it did.
fn measure(what: &str, core: &str, action: impl FnOnce()) -> SaveWork {
    SAVE_WORK.take();
    HASH_DELAY.set(DELAY);
    let started = Instant::now();
    action();
    let elapsed = started.elapsed();
    HASH_DELAY.set(Duration::ZERO);
    let work = SAVE_WORK.take();
    println!("{core}: {what}: {work:?}, {elapsed:.1?} with {DELAY:?} hashes");
    assert!(elapsed >= DELAY * work.hashes as u32);
    work
}

fn work(hashes: usize, scans: usize) -> SaveWork {
    SaveWork {
        hashes,
        scans,
        sibling_reads: scans * SIBLINGS,
    }
}

fn assert_bound(slot: &Path, marker: &str) {
    let store = CoSaveStore::load_from_file(&cosave_path_for_save(slot)).unwrap();
    assert_eq!(
        store.save_hash(),
        Some(fablex_sdk::hash_file_sha256(slot).unwrap())
    );
    let keeper = store.scoped("keeper").unwrap();
    assert_eq!(keeper.get("marker").unwrap().unwrap(), marker.as_bytes());
    assert!(!pending_cosave_path_for_save(slot).exists());
    // Another session's snapshot never runs this session's callbacks.
    assert_eq!(callbacks(), serde_json::json!(0));
}

fn paired_load(f: Fixture) {
    seed_siblings(&f);
    mark("b");
    notify_game_saved(&f.b).unwrap();
    // A sibling with the same bytes and a later checkpoint must not win over the slot's own.
    let own = cosave_path_for_save(&f.b);
    let copy = cosave_path_for_save(&f.saves.join("other00.sav"));
    let mut newer = CoSaveStore::load_from_file(&own).unwrap();
    newer.set_checkpoint(newer.checkpoint() + 5);
    newer.save_to_file(&copy).unwrap();
    let did = measure("load of a paired slot", f.core, || {
        notify_game_loaded(&f.b).unwrap();
    });
    let pairing = || active_script_host().unwrap().cosave_pairing();
    assert_eq!(pairing(), fablex_sdk::PairingState::Paired);
    assert_eq!(did, work(1, 0));

    // Without its own co-save the slot still needs the scan, once.
    fs::remove_file(&own).unwrap();
    let did = measure("load repaired from a sibling", f.core, || {
        notify_game_loaded(&f.b).unwrap();
    });
    assert_eq!(pairing(), fablex_sdk::PairingState::Repaired);
    assert_eq!(did, work(1, 1));
}

fn disk_only_completion(f: Fixture) {
    seed_siblings(&f);
    let slot = f.saves.join("crashed.sav");
    fs::write(&slot, b"finished save").unwrap();
    leave_pending(&slot, "first");
    let did = measure("completion of a snapshot found on disk", f.core, || {
        notify_game_saved(&slot).unwrap();
    });
    assert_bound(&slot, "first");
    assert_eq!(did, work(1, 1));
}

fn live_completion(f: Fixture) {
    seed_siblings(&f);
    notify_game_saving(&f.b).unwrap();
    fs::write(&f.b, b"written by the game").unwrap();
    let did = measure("completion of this session's snapshot", f.core, || {
        push_event(LifecycleEvent {
            kind: LifecycleKind::Saved,
            path: Some(f.b.clone()),
        });
        tick();
    });
    assert_eq!(callbacks(), serde_json::json!(1));
    assert_eq!(did, work(1, 0));
}

/// The first hash proves nothing once either file changed under it.
fn files_changed_during_the_hash(f: Fixture) {
    seed_siblings(&f);
    for swap_pending in [false, true] {
        let slot = f.saves.join(format!("racing{swap_pending}.sav"));
        fs::write(&slot, b"early bytes").unwrap();
        leave_pending(&slot, "first");
        let path = slot.clone();
        DURING_SAVE_HASH.set(Some(Box::new(move || {
            if swap_pending {
                leave_pending(&path, "second");
            } else {
                fs::write(&path, b"the final and longer bytes").unwrap();
            }
        })));
        let did = measure("completion with a change during the hash", f.core, || {
            notify_game_saved(&slot).unwrap();
        });
        assert_bound(&slot, if swap_pending { "second" } else { "first" });
        assert_eq!((did.hashes, did.scans), (2, 1));
    }
}

#[test]
fn saves_and_loads_hash_and_scan_only_when_it_can_change_the_outcome() {
    run_isolated("save_work", || {
        for core in ["fablex", "sledgehammer"] {
            run_cases(
                core,
                &[
                    paired_load,
                    disk_only_completion,
                    live_completion,
                    files_changed_during_the_hash,
                ],
            );
        }
    });
}
