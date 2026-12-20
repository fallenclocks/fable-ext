//! Rejected save attempts and replayed completion notifications across worlds.
use super::*;

enum FirstCompletion {
    Readable,
    MissingAfterLoad,
    MissingBeforeQueuedLoad,
    MissingWhileUntrusted,
}

pub(super) fn delayed_first_completion_after_strip_error(f: Fixture) {
    check_first_completion(f, FirstCompletion::Readable);
}

#[test]
fn rejected_completion_missing_after_load() {
    run_isolated("missing_after_load", || {
        for core in ["fablex", "sledgehammer"] {
            run_cases(
                core,
                &[|f| check_first_completion(f, FirstCompletion::MissingAfterLoad)],
            );
        }
    });
}

#[test]
fn rejected_completion_missing_before_queued_load() {
    run_isolated("missing_before_load", || {
        for core in ["fablex", "sledgehammer"] {
            run_cases(
                core,
                &[|f| check_first_completion(f, FirstCompletion::MissingBeforeQueuedLoad)],
            );
        }
    });
}

#[test]
fn rejected_completion_missing_while_untrusted() {
    run_isolated("missing_untrusted", || {
        for core in ["fablex", "sledgehammer"] {
            run_cases(
                core,
                &[|f| check_first_completion(f, FirstCompletion::MissingWhileUntrusted)],
            );
        }
    });
}

fn check_first_completion(f: Fixture, first: FirstCompletion) {
    use InventoryMode::*;
    let bridge = Arc::new(FallibleInventory {
        live: f.inventory.clone(),
        mode: Mutex::new(Complete),
        store: active_script_host().unwrap().cosave().clone(),
    });
    runtime::lock_runtime().as_mut().unwrap().test_persistence = Some(bridge.clone());
    let a = f.saves.join("delayed_failure.sav");
    fs::write(&a, b"original").unwrap();
    mark("A");
    let sidecar = notify_game_saved(&a).unwrap();
    let original = fs::read(&sidecar).unwrap();
    let stored_slot = || {
        CoSaveStore::load_from_file(&sidecar)
            .unwrap()
            .scoped("keeper")
            .unwrap()
            .get_json::<String>("slot")
            .unwrap()
    };
    let before = callbacks();

    *bridge.mode.lock().unwrap() = StripError;
    assert!(notify_game_saving(&a).is_err());
    fs::write(&a, b"changed").unwrap();
    let held = f.saves.join("_held.tmp");
    if !matches!(first, FirstCompletion::Readable) {
        fs::rename(&a, &held).unwrap();
    }
    *bridge.mode.lock().unwrap() = Complete;
    match first {
        FirstCompletion::MissingBeforeQueuedLoad => {
            for (kind, path) in [(LifecycleKind::Saved, &a), (LifecycleKind::Loaded, &f.b)] {
                push_event(LifecycleEvent {
                    kind,
                    path: Some(path.clone()),
                });
            }
            tick();
        }
        FirstCompletion::MissingWhileUntrusted => {
            assert!(notify_game_saved(&a).is_err());
            notify_game_loaded(&f.b).unwrap();
        }
        FirstCompletion::Readable | FirstCompletion::MissingAfterLoad => {
            notify_game_loaded(&f.b).unwrap();
        }
    }
    mark("B");
    if matches!(first, FirstCompletion::MissingAfterLoad) {
        notify_game_saved(&a).unwrap();
    }
    if !matches!(first, FirstCompletion::Readable) {
        assert_eq!(callbacks(), before);
        assert_eq!(fs::read(&sidecar).unwrap(), original);
        // A second load and another unreadable notice still cannot identify these bytes.
        notify_game_loaded(&f.b).unwrap();
        mark("B");
        notify_game_saved(&a).unwrap();
        // Restore exactly the bytes the failed write produced, then retry its notice.
        fs::rename(&held, &a).unwrap();
    }
    for _ in 0..2 {
        notify_game_saved(&a).unwrap();
        assert_eq!(stored_slot().as_deref(), Some("A"));
        assert_eq!(callbacks(), before);
        assert_eq!(fs::read(&sidecar).unwrap(), original);
    }

    notify_game_saving(&a).unwrap();
    fs::write(&a, b"intentional").unwrap();
    notify_game_saved(&a).unwrap();
    assert_eq!(stored_slot().as_deref(), Some("B"));
    assert_ne!(fs::read(&sidecar).unwrap(), original);
    assert_eq!(callbacks().as_u64().unwrap(), before.as_u64().unwrap() + 1);
}

pub(super) fn rejected_capture_across_queued_load(f: Fixture) {
    let a = f.saves.join("queued_rejection.sav");
    fs::write(&a, b"initial").unwrap();
    mark("A");
    let sidecar = notify_game_saved(&a).unwrap();
    let original = fs::read(&sidecar).unwrap();
    let before = callbacks();
    let queue_load = || {
        push_event(LifecycleEvent {
            kind: LifecycleKind::Loaded,
            path: Some(f.b.clone()),
        })
    };
    let observer = fablex_bridge_api::level0_save_observer();
    observer.set_save_dir(Some(&f.saves));
    queue_load();
    assert!(notify_game_saving(&a).unwrap_err().contains("queued"));
    fs::write(&a, b"rejected").unwrap();
    // The first observer event belongs to the rejected attempt. Another
    // ambiguous batch must not clear the resulting completion receipt.
    for _ in 0..2 {
        assert!(observer.observe_path(&a, true).is_some());
        push_event(LifecycleEvent {
            kind: LifecycleKind::Saved,
            path: Some(a.clone()),
        });
        tick();
        assert_eq!(fs::read(&sidecar).unwrap(), original);
        assert_eq!(callbacks(), before);
        queue_load();
    }
    observer.set_save_dir(None);
    assert!(notify_game_saving(&a).is_err());
    // An open can precede the engine's actual write. Neither the open nor
    // observing its changed bytes later may supersede a direct rejection.
    observer.set_save_dir(Some(&f.saves));
    assert!(observer.observe_path(&a, true).is_some());
    tick();
    mark("B");
    fs::write(&a, b"another rejected write").unwrap();
    assert!(observer.observe_path(&a, true).is_some());
    tick();
    tick();
    observer.set_save_dir(None);
    assert_eq!(fs::read(&sidecar).unwrap(), original);
    assert_eq!(callbacks(), before);
    // A successful new capture supersedes the outstanding veto even when
    // the rejected write has never delivered its completion.
    notify_game_saving(&a).unwrap();
    fs::write(&a, b"intentional").unwrap();
    notify_game_saved(&a).unwrap();
    notify_game_saved(&a).unwrap();
    assert_ne!(fs::read(&sidecar).unwrap(), original);
    assert_eq!(callbacks().as_u64().unwrap(), before.as_u64().unwrap() + 1);
}

pub(super) fn observer_only_recovery_after_rejection(f: Fixture) {
    check_observer_recovery(f, false);
}

#[test]
fn rejected_observer_repeated_ambiguous_write() {
    run_isolated("observer_ambiguous", || {
        for core in ["fablex", "sledgehammer"] {
            run_cases(core, &[|f| check_observer_recovery(f, true)]);
        }
    });
}

fn check_observer_recovery(f: Fixture, ambiguous: bool) {
    use InventoryMode::*;
    let bridge = Arc::new(FallibleInventory {
        live: f.inventory.clone(),
        mode: Mutex::new(StripError),
        store: active_script_host().unwrap().cosave().clone(),
    });
    runtime::lock_runtime().as_mut().unwrap().test_persistence = Some(bridge.clone());
    let a = f.saves.join("observer_only.sav");
    let observer = fablex_bridge_api::level0_save_observer();
    observer.set_save_dir(Some(&f.saves));
    let observe = || {
        assert!(observer.observe_path(&a, true).is_some());
        tick();
        tick();
    };
    fs::write(&a, b"rejected").unwrap();
    observe();
    *bridge.mode.lock().unwrap() = Complete;
    if ambiguous {
        fs::write(&a, b"second rejected write").unwrap();
        for _ in 0..2 {
            push_event(LifecycleEvent {
                kind: LifecycleKind::Loaded,
                path: Some(f.b.clone()),
            });
            observe();
        }
    } else {
        notify_game_loaded(&f.b).unwrap();
    }
    mark("B");
    observe();
    assert!(!pending_cosave_path_for_save(&a).exists());
    assert!(!cosave_path_for_save(&a).exists());
    assert_eq!(callbacks(), serde_json::json!(0));
    fs::write(&a, b"fresh").unwrap();
    observe();
    observer.set_save_dir(None);
    assert!(cosave_path_for_save(&a).exists());
    assert_eq!(callbacks(), serde_json::json!(1));
}

#[derive(Clone, Copy)]
enum RejectedReplay {
    MissingObserver,
    MissingAmbiguousObserver,
    CompletedDirect,
    CompletedObserver,
    CompletedAfterOnly,
    UntrustedAfterOnly,
    SecondDenial,
    QueuedBeforeLoad,
    PausedAfterOnly,
    FirstAmbiguousObserver,
    MissingUntrustedAfterOnly,
    MissingQueuedBeforeLoad,
    MissingFirstAmbiguousObserver,
    MissingSettledObserver,
}

fn run_rejected_replay(case: fn(Fixture)) {
    run_isolated("rejected_replay", move || {
        for core in ["fablex", "sledgehammer"] {
            run_cases(core, &[case]);
        }
    });
}

#[test]
fn rejected_replay_missing_observer() {
    run_rejected_replay(|f| check_rejected_replay(f, RejectedReplay::MissingObserver));
}

#[test]
fn rejected_replay_missing_ambiguous_observer() {
    run_rejected_replay(|f| check_rejected_replay(f, RejectedReplay::MissingAmbiguousObserver));
}

#[test]
fn rejected_replay_completed_direct() {
    run_rejected_replay(|f| check_rejected_replay(f, RejectedReplay::CompletedDirect));
}

#[test]
fn rejected_replay_completed_observer() {
    run_rejected_replay(|f| check_rejected_replay(f, RejectedReplay::CompletedObserver));
}

#[test]
fn rejected_replay_changed_after_only() {
    run_rejected_replay(|f| check_rejected_replay(f, RejectedReplay::CompletedAfterOnly));
}

#[test]
fn rejected_replay_untrusted_after_only() {
    run_rejected_replay(|f| check_rejected_replay(f, RejectedReplay::UntrustedAfterOnly));
}

#[test]
fn rejected_replay_second_denial() {
    run_rejected_replay(|f| check_rejected_replay(f, RejectedReplay::SecondDenial));
}

#[test]
fn rejected_replay_queued_before_load() {
    run_rejected_replay(|f| check_rejected_replay(f, RejectedReplay::QueuedBeforeLoad));
}

#[test]
fn rejected_replay_paused_after_only() {
    run_rejected_replay(|f| check_rejected_replay(f, RejectedReplay::PausedAfterOnly));
}

#[test]
fn rejected_replay_first_ambiguous_observer() {
    run_rejected_replay(|f| check_rejected_replay(f, RejectedReplay::FirstAmbiguousObserver));
}

#[test]
fn rejected_replay_missing_untrusted_after_only() {
    run_rejected_replay(|f| check_rejected_replay(f, RejectedReplay::MissingUntrustedAfterOnly));
}

#[test]
fn rejected_replay_missing_queued_before_load() {
    run_rejected_replay(|f| check_rejected_replay(f, RejectedReplay::MissingQueuedBeforeLoad));
}

#[test]
fn rejected_replay_missing_first_ambiguous_observer() {
    run_rejected_replay(|f| {
        check_rejected_replay(f, RejectedReplay::MissingFirstAmbiguousObserver)
    });
}

#[test]
fn rejected_replay_missing_settled_observer() {
    run_rejected_replay(|f| check_rejected_replay(f, RejectedReplay::MissingSettledObserver));
}

fn check_rejected_replay(f: Fixture, case: RejectedReplay) {
    use RejectedReplay::*;
    let a = f.saves.join("replay.sav");
    let held = f.saves.join("_held.tmp");
    let observer = fablex_bridge_api::level0_save_observer();
    observer.set_save_dir(None);
    let assert_uncaptured = |path: &std::path::Path| {
        assert!(!observer.is_enabled());
        assert!(observer.drain_events().is_empty());
        assert!(!pending_cosave_path_for_save(path).exists());
    };
    fs::write(&a, b"original").unwrap();
    assert_uncaptured(&a);
    mark("A");
    let sidecar = notify_game_saved(&a).unwrap();
    let original = fs::read(&sidecar).unwrap();
    let bridge = Arc::new(FallibleInventory {
        live: f.inventory.clone(),
        mode: Mutex::new(InventoryMode::StripError),
        store: active_script_host().unwrap().cosave().clone(),
    });
    runtime::lock_runtime().as_mut().unwrap().test_persistence = Some(bridge.clone());
    let observe = |missing: bool| {
        if missing {
            fs::rename(&a, &held).unwrap();
        }
        // Windows file hooks must see only the deliberate observation, never
        // fixture setup. Disabling the observer clears its queue, so tick first.
        observer.set_save_dir(Some(&f.saves));
        assert!(observer.drain_events().is_empty());
        assert!(observer.observe_path(&a, true).is_some());
        tick();
        observer.set_save_dir(None);
        if missing {
            fs::rename(&held, &a).unwrap();
        }
        tick();
    };
    match case {
        CompletedDirect | CompletedAfterOnly | SecondDenial | MissingSettledObserver => {
            assert!(notify_game_saving(&a).is_err());
        }
        UntrustedAfterOnly | MissingUntrustedAfterOnly => {
            assert!(notify_game_saving(&f.saves.join("trigger.sav")).is_err());
        }
        PausedAfterOnly => {
            assert!(notify_game_loaded(&PathBuf::new()).is_err());
        }
        _ => {}
    }
    fs::write(&a, b"rejected").unwrap();
    let missing_completion = matches!(case, MissingUntrustedAfterOnly | MissingQueuedBeforeLoad);
    if missing_completion {
        fs::rename(&a, &held).unwrap();
    }
    if matches!(
        case,
        MissingObserver | MissingAmbiguousObserver | CompletedObserver
    ) {
        observe(matches!(case, MissingObserver));
    }
    if matches!(
        case,
        CompletedDirect
            | CompletedObserver
            | CompletedAfterOnly
            | UntrustedAfterOnly
            | MissingUntrustedAfterOnly
            | PausedAfterOnly
            | SecondDenial
            | MissingSettledObserver
    ) {
        assert_uncaptured(&a);
        assert!(notify_game_saved(&a).is_err());
    }
    if matches!(case, SecondDenial) {
        fs::write(&a, b"second denial").unwrap();
        assert_uncaptured(&a);
        assert!(notify_game_saved(&a).is_err());
    }
    *bridge.mode.lock().unwrap() = InventoryMode::Complete;
    match case {
        MissingAmbiguousObserver
        | FirstAmbiguousObserver
        | MissingFirstAmbiguousObserver
        | MissingSettledObserver => {
            if matches!(case, MissingAmbiguousObserver | MissingSettledObserver) {
                // The earlier known digest cannot identify this second write.
                fs::write(&a, b"second rejected write").unwrap();
            }
            assert_uncaptured(&a);
            push_event(LifecycleEvent {
                kind: LifecycleKind::Loaded,
                path: Some(f.b.clone()),
            });
            observe(matches!(
                case,
                MissingAmbiguousObserver | MissingFirstAmbiguousObserver | MissingSettledObserver
            ));
        }
        QueuedBeforeLoad | MissingQueuedBeforeLoad => {
            assert_uncaptured(&a);
            for (kind, path) in [(LifecycleKind::Saved, &a), (LifecycleKind::Loaded, &f.b)] {
                push_event(LifecycleEvent {
                    kind,
                    path: Some(path.clone()),
                });
            }
            tick();
        }
        _ => {
            notify_game_loaded(&f.b).unwrap();
        }
    }
    assert_eq!(callbacks(), serde_json::json!(1));
    assert_eq!(fs::read(&sidecar).unwrap(), original);
    mark("B");
    if missing_completion {
        // No capture or observer ever identified these bytes before the load.
        fs::rename(&held, &a).unwrap();
    }
    if matches!(case, MissingUntrustedAfterOnly) {
        assert_uncaptured(&a);
        notify_game_saved(&a).unwrap();
        assert_eq!(callbacks(), serde_json::json!(1));
        assert_eq!(fs::read(&sidecar).unwrap(), original);
    }
    let other = f.saves.join("unrelated.sav");
    fs::write(&other, b"unrelated").unwrap();
    assert_uncaptured(&other);
    assert!(notify_game_saved(&other).unwrap().is_file());
    assert_eq!(callbacks(), serde_json::json!(2));
    for _ in 0..2 {
        observe(false);
        assert_eq!(callbacks(), serde_json::json!(2));
        assert_eq!(fs::read(&sidecar).unwrap(), original);
        assert!(!pending_cosave_path_for_save(&a).exists());
    }

    if matches!(case, CompletedAfterOnly | MissingUntrustedAfterOnly) {
        assert_uncaptured(&a);
        notify_game_saved(&a).unwrap();
        assert_eq!(callbacks(), serde_json::json!(2));
        fs::write(&a, b"fresh after-only write").unwrap();
        assert_uncaptured(&a);
        notify_game_saved(&a).unwrap();
    } else {
        fs::write(&a, b"fresh observable write").unwrap();
        observe(false);
    }
    assert_eq!(callbacks(), serde_json::json!(3));
    let saved = CoSaveStore::load_from_file(&sidecar).unwrap();
    assert_eq!(
        saved
            .scoped("keeper")
            .unwrap()
            .get_json::<String>("slot")
            .unwrap()
            .as_deref(),
        Some("B")
    );
}
