//! Wave 4B runtime integration tests for `#271` (switchable tick source) and `#273`
//! (Sledgehammer save boundary + skipping co-save when `game.save_game` reports failure).
//!
//! Runs in its own integration test binary so process-wide runtime state never races with
//! other test binaries.

use std::collections::BTreeMap;
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use fablex_abi::FablexStatus;
use fablex_addrlib::resolver::{Resolution, Resolved, ResolvedSource};
use fablex_addrlib::{IdEntry, IdKind, IdTable, PathArg, PathEncoding, Rva, SuccessReturn};
use fablex_bridge_api::GameBuildInfo;
use fablex_core::addressing::{AddressingHost, HookBackend};
use fablex_core::boot::TickSource;
use fablex_core::lifecycle::{self, ID_SAVE_GAME};
use fablex_core::runtime::{
    active_tick_source, bind_tick_source, on_tick_from_source, set_active_tick_source,
};
use fablex_core::{
    boot_stage0, boot_stage1, frames_ticked, notify_game_saved, shutdown_runtime, tick_runtime,
    CoreRuntime,
};

#[derive(Default, Clone)]
struct RecordingBackend {
    detours: Arc<Mutex<BTreeMap<usize, usize>>>,
}

impl HookBackend for RecordingBackend {
    fn create(&self, target: usize, detour: usize) -> Result<usize, String> {
        self.detours.lock().unwrap().insert(target, detour);
        Ok(target)
    }
    fn enable(&self, _target: usize) -> Result<(), String> {
        Ok(())
    }
    fn disable(&self, _target: usize) -> Result<(), String> {
        Ok(())
    }
}

type Fn8 = extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64;

static SAVE_RETURN_VALUE: AtomicU64 = AtomicU64::new(1);

extern "C" fn mock_game_save_path(
    _: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
) -> u64 {
    SAVE_RETURN_VALUE.load(Ordering::Acquire)
}

extern "C" fn mock_game_save_dir(
    _: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
) -> u64 {
    SAVE_RETURN_VALUE.load(Ordering::Acquire)
}

fn write_test_mod(mods_dir: &std::path::Path, mod_id: &str, lua_source: &str) {
    let dir = mods_dir.join(mod_id);
    fs::create_dir_all(dir.join("scripts")).unwrap();
    let manifest = serde_json::json!({
        "schema_version": 1,
        "mod_id": mod_id,
        "name": mod_id,
        "version": "1.0.0",
        "author": "Test",
        "tiers": { "scripts": ["scripts/main.lua"] }
    });
    fs::write(
        dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(dir.join("scripts/main.lua"), lua_source).unwrap();
}

#[test]
fn wave4b_tick_source_and_failed_save_skip_end_to_end() {
    let handle = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            run_tick_source_test();
            run_tick_source_selection_test();
            run_failed_save_tests();
        })
        .unwrap();
    handle.join().unwrap();
}

fn function_entry() -> IdEntry {
    IdEntry {
        module: None,
        kind: IdKind::Function,
        tier: Some(fablex_addrlib::IdTier::Boot),
        description: String::new(),
        signatures: Vec::new(),
        path_arg: None,
        field: None,
        prototype: None,
        success_return: None,
    }
}

/// An ID table that has only `id`, found at `target`.
fn host_with_function(
    id: &str,
    entry: IdEntry,
    target: u64,
    backend: &RecordingBackend,
) -> AddressingHost {
    let table = IdTable {
        format: 1,
        game: "test".to_owned(),
        table_version: 1,
        ids: BTreeMap::from([(id.to_owned(), entry)]),
        builds: BTreeMap::new(),
        module_builds: Default::default(),
        gameplay: Default::default(),
        records: Default::default(),
        pipelines: Default::default(),
        save_folder: None,
    };
    let found = Resolved {
        rva: Rva(0),
        source: ResolvedSource::Table,
    };
    let res = Resolution {
        exe_sha256: "0".repeat(64),
        known_build: true,
        table_version: 1,
        resolved: BTreeMap::from([(id.to_owned(), found)]),
        failed: BTreeMap::new(),
    };
    AddressingHost::from_parts(
        Some(res),
        target,
        GameBuildInfo::default(),
        Box::new(backend.clone()),
    )
    .with_table(table)
}

extern "C" fn mock_game_update(
    a: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
) -> u64 {
    a + 1
}

/// `#389`: `game.update` in the ID table is enough; no setting is needed.
fn run_tick_source_selection_test() {
    let target = mock_game_update as *const () as usize as u64;
    let backend = RecordingBackend::default();
    let with_update = host_with_function(
        lifecycle::ID_GAME_UPDATE,
        function_entry(),
        target,
        &backend,
    );
    let without = host_with_function(ID_SAVE_GAME, function_entry(), target, &backend);

    assert_eq!(bind_tick_source(&without, None), None);
    assert_eq!(active_tick_source(), TickSource::Present);
    let line = bind_tick_source(&without, Some(TickSource::GameUpdate)).unwrap();
    assert_eq!(line["code"], "FX-W060");
    assert_eq!(active_tick_source(), TickSource::Present);

    assert_eq!(
        bind_tick_source(&with_update, Some(TickSource::Present)),
        None
    );
    assert_eq!(active_tick_source(), TickSource::Present);
    assert!(backend.detours.lock().unwrap().is_empty());

    let line = bind_tick_source(&with_update, None).unwrap();
    assert_eq!(line["code"], "FX-I060");
    assert_eq!(active_tick_source(), TickSource::GameUpdate);
    assert!(backend
        .detours
        .lock()
        .unwrap()
        .contains_key(&(target as usize)));

    set_active_tick_source(TickSource::Present);
    lifecycle::clear_game_update();
}

/// `#271`: when `GameUpdate` is the active tick source, ticks, timers, and events run once
/// per `GameUpdate`, `Present` ticks are skipped, and the two sources never overlap.
fn run_tick_source_test() {
    let tmp = tempfile::tempdir().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    fs::create_dir_all(mods_dir.join("_config")).unwrap();
    fs::write(
        mods_dir.join("_config/fablex.toml"),
        "[boot]\nstage1_fallback_seconds = 0\n",
    )
    .unwrap();
    write_test_mod(
        &mods_dir,
        "tick_probe",
        r#"
            ticks = 0
            timer_fired = 0
            events_seen = 0
            fablex.events.on("probe.ping", function()
                events_seen = events_seen + 1
            end)
            fablex.after(0.05, function()
                timer_fired = timer_fired + 1
                fablex.events.emit("probe.ping", {})
            end)
            function on_tick(dt)
                ticks = ticks + 1
            end
        "#,
    );

    let _ = shutdown_runtime();
    boot_stage0(Some(&mods_dir)).unwrap();
    boot_stage1().unwrap();

    // Switch active tick source to GameUpdate.
    set_active_tick_source(TickSource::GameUpdate);
    assert_eq!(active_tick_source(), TickSource::GameUpdate);

    // Present ticks must be ignored while GameUpdate is active.
    assert!(!on_tick_from_source(TickSource::Present, 0.02));
    assert_eq!(frames_ticked(), 0);

    // Four GameUpdate ticks of 0.02s (= 0.08s) fire on_tick 4 times and the 0.05s timer + event once.
    for _ in 0..4 {
        assert!(on_tick_from_source(TickSource::GameUpdate, 0.02));
        // Interleaved Present calls must still be ignored.
        assert!(!on_tick_from_source(TickSource::Present, 0.02));
    }
    assert_eq!(frames_ticked(), 4);

    let host = fablex_core::active_script_host().expect("active script host");
    assert_eq!(
        host.eval_json_in_mod(
            "tick_probe",
            "c",
            "return {ticks, timer_fired, events_seen}"
        )
        .unwrap(),
        serde_json::json!([4, 1, 1])
    );

    // The game stops calling game.update: Present takes over after a second, until it is back.
    let ran = |n: usize| {
        (0..n)
            .filter(|_| on_tick_from_source(TickSource::Present, 0.125))
            .count()
    };
    assert_eq!(ran(7), 0);
    assert_eq!(ran(5), 5);
    assert!(on_tick_from_source(TickSource::GameUpdate, 0.02));
    assert_eq!(ran(7), 0);
    assert_eq!(frames_ticked(), 10);

    let _ = shutdown_runtime();
    assert_eq!(active_tick_source(), TickSource::Present);
}

/// `#273`: failed save skips `on_save` and co-save write, leaves the previous save's co-save
/// byte-identical (with and without `save_dir` fallback), and `on_after_native_save` observes
/// one call per save with the exact `succeeded` flag.
fn run_failed_save_tests() {
    #[cfg(windows)]
    run_single_save_case(false);
    run_single_save_case(true);
}

fn run_single_save_case(with_save_dir: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    let saves_dir = tmp.path().join("Saves");
    fs::create_dir_all(mods_dir.join("_config")).unwrap();
    fs::create_dir_all(&saves_dir).unwrap();

    let cfg = if with_save_dir {
        format!(
            "[boot]\nstage1_fallback_seconds = 0\n[core]\nruntime = \"sledgehammer\"\n[lifecycle]\nsave_dir = {:?}\n",
            saves_dir.to_string_lossy()
        )
    } else {
        "[boot]\nstage1_fallback_seconds = 0\n[core]\nruntime = \"sledgehammer\"\n".to_owned()
    };
    fs::write(mods_dir.join("_config/fablex.toml"), cfg).unwrap();

    write_test_mod(
        &mods_dir,
        "save_probe",
        r#"
            save_count = 0
            function on_save()
                save_count = save_count + 1
                fablex.cosave.set("count", save_count)
            end
        "#,
    );

    let _ = shutdown_runtime();
    let _ = lifecycle::drain_events();
    let _ = lifecycle::drain_failed_saves();
    boot_stage0(Some(&mods_dir)).unwrap();
    boot_stage1().unwrap();
    assert_eq!(
        fablex_core::core_runtime::active(),
        CoreRuntime::Sledgehammer
    );

    // 1. Write an initial valid save + co-save (save_count == 1).
    let save1 = saves_dir.join("slot1.sav");
    fs::write(&save1, b"initial save bytes v1").unwrap();
    let cosave1 = notify_game_saved(&save1).expect("initial co-save written");
    let initial_cosave_bytes = fs::read(&cosave1).expect("read initial co-save");
    assert!(!initial_cosave_bytes.is_empty());

    // 2. Bind `game.save_game` with `success_return = NonZero` (and `path_arg` when !with_save_dir).
    let target = if with_save_dir {
        mock_game_save_dir as *const () as usize as u64
    } else {
        mock_game_save_path as *const () as usize as u64
    };
    let backend = RecordingBackend::default();
    let addr_host = host_with_function(
        ID_SAVE_GAME,
        IdEntry {
            path_arg: (!with_save_dir).then_some(PathArg {
                index: 0,
                encoding: PathEncoding::Utf8,
            }),
            success_return: Some(SuccessReturn::NonZero),
            ..function_entry()
        },
        target,
        &backend,
    );
    let report = lifecycle::bind(&addr_host);
    assert!(report.bound.contains(&ID_SAVE_GAME), "{report:?}");

    #[allow(unsafe_code)]
    let detour: Fn8 = unsafe {
        core::mem::transmute::<usize, Fn8>(
            *backend
                .detours
                .lock()
                .unwrap()
                .get(&(target as usize))
                .unwrap(),
        )
    };

    // Subscribe directly to `sledgehammer_io::save::on_after_native_save`.
    let observed = Arc::new(Mutex::new(Vec::<bool>::new()));
    let obs_clone = Arc::clone(&observed);
    let sh_sub = sledgehammer_io::save::on_after_native_save(
        10,
        Arc::new(move |ctx| {
            obs_clone.lock().unwrap().push(ctx.succeeded);
        }),
    );

    // 3. Failed save (returns 0 under NonZero): must skip on_save & leave slot1.fablex byte-identical.
    SAVE_RETURN_VALUE.store(0, Ordering::Release);
    let save_path_c = format!("{}\0", save1.to_string_lossy());
    let arg0 = if with_save_dir {
        0
    } else {
        save_path_c.as_ptr() as usize as u64
    };
    assert_eq!(detour(arg0, 0, 0, 0, 0, 0, 0, 0), 0);
    assert_eq!(tick_runtime(1.0 / 60.0), FablexStatus::Ok);

    assert_eq!(
        fs::read(&cosave1).unwrap(),
        initial_cosave_bytes,
        "failed save (with_save_dir={with_save_dir}) must leave previous co-save byte-identical"
    );
    let shost = fablex_core::active_script_host().unwrap();
    assert_eq!(
        shost
            .eval_json_in_mod("save_probe", "c", "return save_count")
            .unwrap(),
        serde_json::json!(1),
        "on_save must not run for a failed save"
    );

    // 4. Successful save (returns 1 under NonZero) on updated save bytes: must run on_save & update co-save.
    fs::write(&save1, b"updated save bytes v2").unwrap();
    SAVE_RETURN_VALUE.store(1, Ordering::Release);
    assert_eq!(detour(arg0, 0, 0, 0, 0, 0, 0, 0), 1);
    assert_eq!(tick_runtime(1.0 / 60.0), FablexStatus::Ok);

    assert_eq!(
        shost
            .eval_json_in_mod("save_probe", "c", "return save_count")
            .unwrap(),
        serde_json::json!(2),
        "on_save must run once for a successful save"
    );
    let updated_cosave_bytes = fs::read(&cosave1).unwrap();
    assert_ne!(
        updated_cosave_bytes, initial_cosave_bytes,
        "successful save must write updated co-save"
    );

    sledgehammer_io::save::unregister_after_native_save(sh_sub);
    assert_eq!(
        *observed.lock().unwrap(),
        vec![false, true],
        "on_after_native_save must see one call per save with exact succeeded flag"
    );

    let log_raw = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
    assert!(
        log_raw.contains("Game save function reported failure"),
        "expected failed-save log line in fablex.jsonl:\n{log_raw}"
    );

    let _ = shutdown_runtime();
}
