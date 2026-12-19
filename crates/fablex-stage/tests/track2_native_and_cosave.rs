//! Track 2 integration tests for:
//! - `#291`: unified native guard + per-plugin timing + `perf` + `FX-W413` + startup timing logs
//! - `#292`: `run_on_frame_thread` + off-frame `emit_event` queueing + older-header compatibility
//! - `#294`: background co-save writer (non-blocking frame, quick double-save + load, flush on quit, failed write)

#![allow(unsafe_code)]

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use fablex_abi::{FablexHostApi, FablexPluginVTable, FablexStatus, FablexStr, FABLEX_ABI_MAJOR};
use fablex_bridge_api::{LeaseService, MockEngineBridge};
use fablex_core::native_interop::NativeInteropState;
use fablex_core::native_loader::{NativeHostContext, NativePluginManager};
use fablex_core::native_pipelines::NativePipelineState;
use fablex_core::native_runtime::NativeRuntimeSupport;
use fablex_core::notices::NoticeQueue;
use fablex_core::{
    active_script_host, boot_stage0, boot_stage1, flush_cosave_writes, last_cosave_write_timing,
    notify_game_loaded, notify_game_saved, set_cosave_test_write_delay, shutdown_runtime,
    tick_runtime,
};
use fablex_scene::{CallbackMultiplexer, ModManifest, PipelineRegistry, ResolvedMod};
use fablex_script::{Console, EventBus, InteropRegistry, ScriptHost, ScriptHostOptions};
use fablex_sdk::{CoSaveStore, HostApi};

static RUNTIME_SERIAL: Mutex<()> = Mutex::new(());

fn write_lua_mod(mods_dir: &Path, mod_id: &str, lua_code: &str) {
    let dir = mods_dir.join(mod_id);
    fs::create_dir_all(dir.join("scripts")).unwrap();
    let manifest = serde_json::json!({
        "schema_version": 1,
        "mod_id": mod_id,
        "name": mod_id,
        "version": "1.0.0",
        "author": "Test",
        "requires_fablex": ">=0.1.0",
        "tiers": { "scripts": ["scripts/main.lua"] }
    });
    fs::write(
        dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(dir.join("scripts/main.lua"), lua_code).unwrap();
}

fn make_resolved_lua_mod(root: &Path, mod_id: &str, lua_code: &str) -> ResolvedMod {
    write_lua_mod(root, mod_id, lua_code);
    let dir = root.join(mod_id);
    let manifest_raw = fs::read_to_string(dir.join("manifest.json")).unwrap();
    let val: serde_json::Value = serde_json::from_str(&manifest_raw).unwrap();
    let manifest = ModManifest::from_json_value(val, Some(mod_id), None).unwrap();
    ResolvedMod {
        mod_id: mod_id.to_owned(),
        priority: 0,
        manifest,
        mod_dir: Some(dir),
        real_path: None,
        source_mod_name: None,
    }
}

fn new_test_manager(
    event_bus: Arc<EventBus>,
    interop: Arc<InteropRegistry>,
) -> (NativePluginManager, Arc<NoticeQueue>) {
    let notices = Arc::new(NoticeQueue::new());
    let mut mgr = NativePluginManager::new(NativeHostContext {
        event_bus,
        cosave: Arc::new(Mutex::new(CoSaveStore::new())),
        merged_configs: Mutex::new(BTreeMap::new()),
        domain_available: [false; 6],
        interop,
        leases: Arc::new(LeaseService::new()),
        morphs: Arc::new(fablex_script::MorphHost::new(
            Arc::new(MockEngineBridge::new()),
            Arc::new(Mutex::new(CoSaveStore::new())),
        )),
        pipelines: Arc::new(PipelineRegistry::new()),
        interop_state: NativeInteropState::default(),
        pipeline_state: NativePipelineState::default(),
        runtime_state: NativeRuntimeSupport::default(),
        actuator: None,
    });
    mgr.set_notices(Arc::clone(&notices));
    (mgr, notices)
}

#[test]
fn issue291_slow_native_tick_appears_in_perf_warns_fx_w413_and_never_throttles() {
    let _serial = RUNTIME_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    static SLOW_TICKS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn slow_tick(_ctx: *mut c_void, _dt: f32) -> FablexStatus {
        SLOW_TICKS.fetch_add(1, Ordering::AcqRel);
        std::thread::sleep(Duration::from_millis(3));
        FablexStatus::Ok
    }

    let script_host = Arc::new(ScriptHost::new(ScriptHostOptions {
        engine_bridge: Arc::new(MockEngineBridge::new().with_all_mock_domains()),
        multiplexer: Arc::new(CallbackMultiplexer::new()),
        cosave: Arc::new(Mutex::new(CoSaveStore::new())),
        config_override_dir: None,
    }));
    let (mut mgr, notices) = new_test_manager(
        Arc::clone(script_host.event_bus()),
        Arc::clone(script_host.interop()),
    );
    let tracker = mgr.perf_tracker().expect("perf tracker");
    tracker.set_slow_threshold(Duration::from_millis(1));
    tracker.set_slow_runs_before_warn(5);

    let mut vtable = FablexPluginVTable::empty();
    vtable.on_tick = Some(slow_tick);
    SLOW_TICKS.store(0, Ordering::Release);
    mgr.register_in_memory_plugin_for_tests("slow_native", vtable);

    for frame in 1..=10 {
        mgr.tick_all_at_frame(frame, 1.0 / 60.0);
    }

    // Warn-only: native DLL ticks are NEVER throttled.
    assert_eq!(
        SLOW_TICKS.load(Ordering::Acquire),
        10,
        "slow native plugin must still run every single frame"
    );

    let w413: Vec<_> = notices
        .history()
        .into_iter()
        .filter(|n| n.code == "FX-W413" && n.mod_id.as_deref() == Some("slow_native"))
        .collect();
    assert_eq!(w413.len(), 1, "expected exactly one FX-W413 warning");

    let snap = tracker.snapshot();
    let entry = snap
        .iter()
        .find(|e| e.mod_id == "slow_native")
        .expect("slow_native in perf snapshot");
    assert!(
        entry.avg_ms >= 2.0,
        "expected ~3ms avg_ms for 3ms sleep, got {:.3} ms",
        entry.avg_ms
    );
    assert_eq!(entry.slowest_site, "on_tick");
    assert_eq!(entry.runs, 10);

    // Console `perf` command renders native plugins + direct-hooks caveat.
    let perf_for_console = Arc::clone(&tracker);
    let mut console = Console::new(Arc::clone(&script_host))
        .with_native_perf(Arc::new(move || perf_for_console.snapshot()));
    console.submit("perf");
    let joined: String = console
        .view()
        .lines
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined.contains("slow_native") && joined.contains("on_tick"),
        "perf output must list slow_native and slowest site:\n{joined}"
    );
    assert!(
        joined.contains("directly"),
        "perf output must note direct game hooks are not included:\n{joined}"
    );
}

#[test]
fn issue291_native_event_callback_is_guarded_attributed_and_timed() {
    let _serial = RUNTIME_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    static SEEN_MOD_AND_SITE: Mutex<Option<(u16, String)>> = Mutex::new(None);
    unsafe extern "C" fn event_cb(_ud: *mut c_void, _topic: FablexStr, _payload: FablexStr) {
        std::thread::sleep(Duration::from_millis(2));
        // Inside the guarded native event callback, the active breadcrumb ring must show
        // `ev_fault_mod` in flight at `event:test.event_fault` (the same causal attribution
        // crashwatch reads when a hardware fault occurs inside `on_tick`).
        if let Some(backing) = fablex_bridge_api::breadcrumbs::global() {
            let expected_ix = fablex_bridge_api::breadcrumbs::mod_index("ev_fault_mod");
            let rings = backing.arena().snapshot();
            for ring in &rings {
                if let Some(&(_boundary, mod_ix, site)) = ring.active.last() {
                    if mod_ix == expected_ix {
                        let site_name = backing.sites().resolve(site).unwrap_or_default();
                        *SEEN_MOD_AND_SITE.lock().unwrap() = Some((mod_ix, site_name));
                    }
                }
            }
        }
    }

    let region: Arc<fablex_bridge_api::breadcrumbs::BreadcrumbRegion> =
        Arc::from(Box::<fablex_bridge_api::breadcrumbs::BreadcrumbRegion>::default());
    fablex_bridge_api::breadcrumbs::install_global(
        Arc::clone(&region) as Arc<dyn fablex_bridge_api::breadcrumbs::BreadcrumbBacking>
    );

    let event_bus = Arc::new(EventBus::new());
    let interop = Arc::new(InteropRegistry::new());
    let (mut mgr, _) = new_test_manager(Arc::clone(&event_bus), interop);
    fablex_bridge_api::breadcrumbs::set_load_order(&["ev_fault_mod".to_owned()]);
    mgr.register_in_memory_plugin_for_tests("ev_fault_mod", FablexPluginVTable::empty());

    let api = mgr.host_api_for_tests();
    let sub_fn = api.subscribe_event.expect("subscribe_event");
    let mut handle = fablex_abi::FablexCallbackHandle(0);
    let st = unsafe {
        sub_fn(
            api.host_ctx,
            FablexStr::from_str("ev_fault_mod"),
            FablexStr::from_str("test.event_fault"),
            Some(event_cb),
            core::ptr::null_mut(),
            &mut handle,
        )
    };
    assert_eq!(st, FablexStatus::Ok);

    // Emit the event on the frame thread; guard must catch the fault and record attribution + timing.
    *SEEN_MOD_AND_SITE.lock().unwrap() = None;
    event_bus
        .emit("test.event_fault", &serde_json::json!({ "ok": true }))
        .unwrap();

    let (mod_ix, site) = SEEN_MOD_AND_SITE
        .lock()
        .unwrap()
        .clone()
        .expect("breadcrumb must be recorded inside native event callback");
    assert_eq!(
        mod_ix,
        fablex_bridge_api::breadcrumbs::mod_index("ev_fault_mod")
    );
    assert_eq!(site, "event:test.event_fault");

    let snap = mgr.perf_tracker().unwrap().snapshot();
    let entry = snap
        .iter()
        .find(|e| e.mod_id == "ev_fault_mod")
        .expect("ev_fault_mod timed");
    assert_eq!(entry.slowest_site, "event:test.event_fault");
    assert!(
        entry.slowest_call_ms >= 1.0,
        "expected timed event callback >= 1ms, got {:.3}",
        entry.slowest_call_ms
    );
}

#[test]
fn issue292_run_on_frame_thread_fifo_unload_drop_quota_off_frame_event_and_old_header() {
    // 1. Worker thread calls `run_on_frame_thread` 1,000 times -> all run on tick thread,
    //    in FIFO order 0..1000, exactly once.
    let tmp = tempfile::tempdir().unwrap();
    let script_host = Arc::new(ScriptHost::new(ScriptHostOptions {
        engine_bridge: Arc::new(MockEngineBridge::new().with_all_mock_domains()),
        multiplexer: Arc::new(CallbackMultiplexer::new()),
        cosave: Arc::new(Mutex::new(CoSaveStore::new())),
        config_override_dir: None,
    }));
    let lua_listener = make_resolved_lua_mod(
        tmp.path(),
        "lua_listener",
        r#"
            RECEIVED = {}
            fablex.events.on("worker.ping", function(payload)
                RECEIVED[#RECEIVED + 1] = payload.seq
            end)
        "#,
    );
    script_host.load_resolved_mods(&[lua_listener], None);

    let (mut mgr, _) = new_test_manager(
        Arc::clone(script_host.event_bus()),
        Arc::clone(script_host.interop()),
    );
    mgr.register_in_memory_plugin_for_tests("worker_mod", FablexPluginVTable::empty());
    mgr.register_in_memory_plugin_for_tests("reloaded_mod", FablexPluginVTable::empty());
    mgr.register_in_memory_plugin_for_tests("shutdown_mod", FablexPluginVTable::empty());

    let api_ptr: *const FablexHostApi = mgr.host_api_for_tests();
    let api_addr = api_ptr as usize;

    // 6. Older plugin header compatibility: struct_size >= offset of run_on_frame_thread.
    let old_header_size = core::mem::offset_of!(FablexHostApi, run_on_frame_thread);
    let host_api_ref = unsafe { &*api_ptr };
    assert!(
        (host_api_ref.struct_size as usize) > old_header_size,
        "new host struct_size ({}) must exceed pre-#292 header size ({old_header_size})",
        host_api_ref.struct_size
    );
    assert_eq!(host_api_ref.abi_major, FABLEX_ABI_MAJOR);

    let results: Arc<Mutex<Vec<(usize, ThreadId)>>> =
        Arc::new(Mutex::new(Vec::with_capacity(1000)));
    let results_bg = Arc::clone(&results);
    let tick_tid = std::thread::current().id();

    // Spawn worker thread: enqueue 1,000 frame tasks AND emit an off-frame event.
    let worker = std::thread::spawn(move || {
        let sdk =
            unsafe { HostApi::from_raw_for_mod(api_addr as *const FablexHostApi, "worker_mod") }
                .expect("valid host api")
                .keep()
                .expect("keep host");
        for i in 0..1000usize {
            let res_clone = Arc::clone(&results_bg);
            sdk.run_on_frame_thread(move || {
                res_clone
                    .lock()
                    .unwrap()
                    .push((i, std::thread::current().id()));
            })
            .expect("enqueue frame task");
        }
        // Emit event from worker thread -> must NOT execute Lua on worker thread!
        sdk.api()
            .unwrap()
            .emit_event("worker.ping", &serde_json::json!({ "seq": 42 }))
            .expect("off-frame emit_event queued");
    });
    worker.join().unwrap();

    // Before ticking on the frame thread, neither the 1,000 tasks nor the Lua subscriber ran!
    assert!(results.lock().unwrap().is_empty());
    assert_eq!(
        script_host
            .eval_json_in_mod("lua_listener", "c", "return #RECEIVED")
            .unwrap(),
        serde_json::json!(0),
        "off-frame emit_event must not invoke Lua subscriber on the worker thread"
    );

    // 2. Queue a callback for `reloaded_mod`, then unload (hot-reload) it before ticking.
    let dropped_counter = Arc::new(AtomicUsize::new(0));
    {
        let c = Arc::clone(&dropped_counter);
        let sdk = unsafe { HostApi::from_raw_for_mod(api_ptr, "reloaded_mod") }.unwrap();
        sdk.run_on_frame_thread(move || {
            c.fetch_add(1, Ordering::AcqRel);
        })
        .unwrap();
    }
    mgr.unload_mod("reloaded_mod");

    // Now tick on the frame thread!
    mgr.tick_all_at_frame(1, 1.0 / 60.0);

    // Verify all 1,000 callbacks ran on `tick_tid`, in exact order 0..1000, once each.
    let ran = results.lock().unwrap();
    assert_eq!(ran.len(), 1000);
    for (idx, (seq, tid)) in ran.iter().enumerate() {
        assert_eq!(*seq, idx, "tasks must execute in FIFO order");
        assert_eq!(*tid, tick_tid, "tasks must execute on the frame thread");
    }
    drop(ran);

    // Verify unloaded mod's queued callback never ran.
    assert_eq!(
        dropped_counter.load(Ordering::Acquire),
        0,
        "callback queued before unload/hot-reload must never run"
    );

    // Verify off-frame event reached Lua subscriber on the frame thread.
    assert_eq!(
        script_host
            .eval_json_in_mod("lua_listener", "c", "return RECEIVED")
            .unwrap(),
        serde_json::json!([42])
    );

    // 3. Full queue returns `ErrQuotaExceeded` and the runtime keeps running.
    mgr.frame_queue().unwrap().set_max_tasks_per_mod(4);
    let ran_quota = Arc::new(AtomicUsize::new(0));
    let sdk = unsafe { HostApi::from_raw_for_mod(api_ptr, "worker_mod") }.unwrap();
    for _ in 0..4 {
        let c = Arc::clone(&ran_quota);
        sdk.run_on_frame_thread(move || {
            c.fetch_add(1, Ordering::AcqRel);
        })
        .unwrap();
    }
    let overflow = sdk.run_on_frame_thread(|| {});
    match overflow {
        Err(fablex_sdk::SdkError::HostStatus {
            status: FablexStatus::ErrQuotaExceeded,
            ..
        }) => {}
        other => panic!("expected ErrQuotaExceeded on full queue, got {other:?}"),
    }
    mgr.tick_all_at_frame(2, 1.0 / 60.0);
    assert_eq!(ran_quota.load(Ordering::Acquire), 4);

    // 4. Shutdown discards queued callbacks without running them.
    let shutdown_ran = Arc::new(AtomicUsize::new(0));
    {
        let c = Arc::clone(&shutdown_ran);
        let sdk_s = unsafe { HostApi::from_raw_for_mod(api_ptr, "shutdown_mod") }.unwrap();
        sdk_s
            .run_on_frame_thread(move || {
                c.fetch_add(1, Ordering::AcqRel);
            })
            .unwrap();
    }
    mgr.unload_all();
    assert_eq!(
        shutdown_ran.load(Ordering::Acquire),
        0,
        "callbacks queued before shutdown must never run"
    );
}

#[test]
fn issue294_and_291_background_cosave_and_startup_timing() {
    let _serial = RUNTIME_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let _ = shutdown_runtime();

    let tmp = tempfile::tempdir().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    let saves_dir = tmp.path().join("saves");
    fs::create_dir_all(&mods_dir).unwrap();
    fs::create_dir_all(&saves_dir).unwrap();

    write_lua_mod(
        &mods_dir,
        "cosave_tester",
        r#"
            VAL = 0
            function on_save()
                fablex.cosave.set("val", VAL)
            end
            function on_load()
                VAL = fablex.cosave.get("val") or -1
            end
        "#,
    );

    boot_stage0(Some(&mods_dir)).expect("stage 0");
    boot_stage1().expect("stage 1");
    assert_eq!(tick_runtime(1.0 / 60.0), FablexStatus::Ok);

    // #291: Check startup timing lines in `fablex.jsonl`.
    fablex_core::runtime_log::flush_active();
    let log_text = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
    for expected_step in [
        "stage0.scene_check",
        "stage0.address_resolve",
        "stage0.cache_vfs_mount",
        "stage0.total",
        "stage1.lua_mod",
        "stage1.total",
        "boot.to_first_frame",
    ] {
        assert!(
            log_text.contains(expected_step),
            "expected startup timing step '{expected_step}' in fablex.jsonl:\n{log_text}"
        );
    }

    // #294: Inject 120ms disk delay -> saving must NOT lengthen the frame!
    set_cosave_test_write_delay(Duration::from_millis(120));
    let host = active_script_host().unwrap();
    let save1 = saves_dir.join("slot1.sav");
    fs::write(&save1, b"save bytes v1").unwrap();
    host.exec_in_mod("cosave_tester", "v1", "VAL = 111")
        .unwrap();

    let t0 = Instant::now();
    let sidecar = notify_game_saved(&save1).expect("save 1");
    let elapsed_save1 = t0.elapsed();
    assert!(
        elapsed_save1 < Duration::from_millis(80),
        "slow disk write (120ms) must not block the frame thread; took {elapsed_save1:?}"
    );

    // Save twice quickly, then immediately load -> must get the SECOND co-save (222)!
    fs::write(&save1, b"save bytes v2").unwrap();
    host.exec_in_mod("cosave_tester", "v2", "VAL = 222")
        .unwrap();
    notify_game_saved(&save1).expect("save 2");
    host.exec_in_mod("cosave_tester", "clobber", "VAL = 0")
        .unwrap();
    notify_game_loaded(&save1).expect("load immediately after double-save");
    assert_eq!(
        host.eval_json_in_mod("cosave_tester", "check", "return VAL")
            .unwrap(),
        serde_json::json!(222),
        "load immediately after quick double-save must return the second co-save"
    );

    // Flush and verify timing stats recorded.
    assert!(flush_cosave_writes(Duration::from_secs(5)));
    let timing = last_cosave_write_timing().expect("cosave write timing recorded");
    assert!(timing.ok && timing.size_bytes > 0 && timing.elapsed_ms >= 100.0);

    // Failed write: blocking path (a directory occupying the sidecar path) must log FX-W060
    // and leave the previous valid co-save (`slot1.fablex`) intact.
    let prior_bytes = fs::read(&sidecar).unwrap();
    let blocked_save = saves_dir.join("blocked.sav");
    fs::write(&blocked_save, b"blocked save bytes").unwrap();
    fs::create_dir_all(saves_dir.join("blocked.fablex")).unwrap();
    set_cosave_test_write_delay(Duration::ZERO);
    let _ = notify_game_saved(&blocked_save);
    assert!(flush_cosave_writes(Duration::from_secs(5)));
    fablex_core::runtime_log::flush_active();
    let log_after_fail = fs::read_to_string(mods_dir.join("_runtime/logs/fablex.jsonl")).unwrap();
    assert!(
        log_after_fail.contains("FX-W060"),
        "failed background co-save write must log FX-W060:\n{log_after_fail}"
    );
    assert_eq!(
        fs::read(&sidecar).unwrap(),
        prior_bytes,
        "previous valid co-save must remain intact after an unrelated write failure"
    );

    // Quit right after a delayed save -> shutdown flushes the complete co-save to disk!
    set_cosave_test_write_delay(Duration::from_millis(80));
    fs::write(&save1, b"save bytes v3").unwrap();
    host.exec_in_mod("cosave_tester", "v3", "VAL = 333")
        .unwrap();
    notify_game_saved(&save1).expect("save 3 before quit");
    shutdown_runtime();

    let on_disk = CoSaveStore::load_from_file(&sidecar).expect("complete co-save flushed on quit");
    let saved_val: i64 = on_disk
        .scoped("cosave_tester")
        .unwrap()
        .get_json("val")
        .unwrap()
        .expect("val key present");
    assert_eq!(saved_val, 333);
}

#[cfg(feature = "mockgame")]
#[test]
fn issue291_mock_game_startup_timings_sum_close_to_total() {
    let _serial = RUNTIME_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let mods_dir = tmp.path().join("mods");
    write_lua_mod(
        &mods_dir,
        "timing_fixture",
        r#"
            function on_init()
                fablex.log.info("timing fixture ready")
            end
        "#,
    );
    let opts = fablex_core::mockgame::MockOptions {
        inputs: vec![mods_dir],
        frames: 3,
        world_ready_frame: 1,
        ..Default::default()
    };
    let report = fablex_core::mockgame::run(&opts);
    assert!(report.passed(), "mock game errors: {:?}", report.errors);

    let steps: BTreeMap<String, f64> = report.startup_timings.iter().cloned().collect();
    for required in [
        "bridge_init",
        "address_resolve",
        "content_load",
        "lua_mod:timing_fixture",
        "init_lifecycle",
        "first_frame",
        "boot.to_first_frame",
    ] {
        assert!(
            steps.contains_key(required),
            "missing mock startup timing '{required}': {steps:?}"
        );
    }
    let total = steps["boot.to_first_frame"];
    let step_sum: f64 = steps
        .iter()
        .filter(|(k, _)| k.as_str() != "boot.to_first_frame")
        .map(|(_, v)| *v)
        .sum();
    assert!(total > 0.0 && step_sum > 0.0);
    assert!(
        step_sum <= total * 1.25 + 1.0,
        "step sum ({step_sum:.2}ms) should not exceed total ({total:.2}ms) significantly"
    );
    assert!(
        !report.timing_logs.is_empty()
            && report
                .timing_logs
                .iter()
                .all(|l| l.contains("\"component\":\"fablex-timing\"")),
        "mock game must emit fablex-timing JSONL lines"
    );
}
