//! Track 2 tests for `#293` (cooperative Lua task pausing at the instruction cap) and
//! `#290` (debounced background `fablex.config.set` writes).

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fablex_bridge_api::MockEngineBridge;
use fablex_scene::{CallbackMultiplexer, ModManifest, ResolvedMod};
use fablex_script::{
    Console, FrameEvent, FrameSettings, ModVmStatus, ScriptHost, ScriptHostOptions,
};
use fablex_sdk::CoSaveStore;
use serde_json::json;

fn make_mod(root: &Path, mod_id: &str, max_tick: Option<u64>, script: &str) -> ResolvedMod {
    let dir = root.join(mod_id);
    fs::create_dir_all(dir.join("scripts")).unwrap();
    let mut manifest = json!({
        "schema_version": 1,
        "mod_id": mod_id,
        "name": mod_id,
        "version": "1.0.0",
        "author": "Test",
        "tiers": { "scripts": ["scripts/main.lua"] }
    });
    if let Some(limit) = max_tick {
        manifest["lua_limits"] = json!({
            "max_instructions_per_tick": limit,
            "max_instructions_per_call": 5_000_000
        });
    }
    fs::write(
        dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(dir.join("scripts/main.lua"), script).unwrap();
    let parsed = ModManifest::from_json_value(manifest, Some(mod_id), None).unwrap();
    ResolvedMod {
        mod_id: mod_id.to_owned(),
        priority: 0,
        manifest: parsed,
        mod_dir: Some(dir),
        real_path: None,
        source_mod_name: None,
    }
}

fn host_with_config_dir(override_dir: &Path) -> ScriptHost {
    ScriptHost::new(ScriptHostOptions {
        engine_bridge: Arc::new(MockEngineBridge::new().with_all_mock_domains()),
        multiplexer: Arc::new(CallbackMultiplexer::new()),
        cosave: Arc::new(Mutex::new(CoSaveStore::new())),
        config_override_dir: Some(override_dir.to_path_buf()),
    })
}

#[test]
fn issue293_long_task_without_yield_completes_across_frames_with_zero_overruns() {
    let tmp = tempfile::tempdir().unwrap();
    let host = ScriptHost::with_mock_bridge();
    host.set_frame_settings(FrameSettings {
        budget: Duration::ZERO,
        slow_mod: Duration::from_secs(10),
        throttle_slow_mods: false,
    });

    // Sum 1..=200_000 inside a task with a 15_000 per-tick cap and ZERO manual yields.
    // (Proves multi-frame cooperative pause -> resume -> exact sum, no FX-W410, no strike.)
    let m = make_mod(
        tmp.path(),
        "sum_task",
        Some(15_000),
        r#"
            done = false
            total = 0
            progress = 0
            seen_midway = false
            fablex.events.on("probe.check", function()
                if progress > 0 and not done then
                    seen_midway = true
                end
            end)
            fablex.task(function()
                local s = 0
                for i = 1, 200000 do
                    s = s + i
                    progress = i
                end
                total = s
                done = true
            end)
        "#,
    );
    host.load_resolved_mods(&[m], None);

    let mut frames = 0u32;
    let mut overruns = 0u32;
    while frames < 400 {
        frames += 1;
        let report = host.run_frame(1.0 / 60.0);
        for ev in &report.events {
            if matches!(ev, FrameEvent::TickOverBudget { .. }) {
                overruns += 1;
            }
        }
        if frames == 2 {
            // Event handler runs while task is paused and sees live midway state.
            let _ = host.event_bus().emit("probe.check", &json!({}));
        }
        if host
            .eval_json_in_mod("sum_task", "c", "return done")
            .unwrap()
            == json!(true)
        {
            break;
        }
    }

    assert_eq!(overruns, 0, "cooperative task pause must emit zero FX-W410");
    assert_eq!(host.mod_status("sum_task"), Some(ModVmStatus::Active));
    assert!(
        frames > 2,
        "task should have spanned multiple frames (frames={frames})"
    );
    // 200000 * 200001 / 2 = 20000100000
    assert_eq!(
        host.eval_json_in_mod("sum_task", "c", "return {done, total, seen_midway}")
            .unwrap(),
        json!([true, 20_000_100_000i64, true])
    );

    let stats = host.frame_stats();
    let st = stats.iter().find(|s| s.mod_id == "sum_task").unwrap();
    assert!(
        st.task_pauses > 0,
        "expected task_pauses > 0, got {}",
        st.task_pauses
    );
    assert_eq!(st.overruns, 0);

    // Console `perf` displays the pauses column.
    let mut console = Console::new(Arc::new(host));
    console.submit("perf");
    let text: String = console
        .view()
        .lines
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("pauses"),
        "perf must list pauses column:\n{text}"
    );
}

#[test]
fn issue293_on_tick_and_table_sort_comparator_still_hit_fx_w410() {
    let tmp = tempfile::tempdir().unwrap();
    let host = ScriptHost::with_mock_bridge();
    host.set_frame_settings(FrameSettings {
        budget: Duration::ZERO,
        slow_mod: Duration::from_secs(10),
        throttle_slow_mods: false,
    });

    let tick_hog = make_mod(
        tmp.path(),
        "tick_hog",
        Some(5_000),
        r#"
            function on_tick(dt)
                local s = 0
                for i = 1, 200000 do s = s + i end
            end
        "#,
    );
    let sort_hog = make_mod(
        tmp.path(),
        "sort_hog",
        Some(5_000),
        r#"
            fablex.task(function()
                local t = {}
                for i = 1, 300 do t[i] = 301 - i end
                table.sort(t, function(a, b)
                    local s = 0
                    for k = 1, 50 do s = s + k end
                    return a < b
                end)
            end)
        "#,
    );
    host.load_resolved_mods(&[tick_hog, sort_hog], None);

    let mut tick_over = false;
    let mut sort_over = false;
    for _ in 0..5 {
        let rep = host.run_frame(1.0 / 60.0);
        for ev in rep.events {
            if let FrameEvent::TickOverBudget { mod_id, .. } = ev {
                if mod_id == "tick_hog" {
                    tick_over = true;
                }
                if mod_id == "sort_hog" {
                    sort_over = true;
                }
            }
        }
    }
    assert!(
        tick_over,
        "on_tick runaway loop must still stop with FX-W410"
    );
    assert!(
        sort_over,
        "task hitting cap inside non-yieldable table.sort comparator must stop with FX-W410"
    );
}

#[test]
fn issue293_fifty_mods_running_endless_tasks_stay_bounded_and_unquarantined() {
    let tmp = tempfile::tempdir().unwrap();
    let host = ScriptHost::with_mock_bridge();
    host.set_frame_settings(FrameSettings {
        budget: Duration::from_millis(2),
        slow_mod: Duration::from_secs(10),
        throttle_slow_mods: false,
    });
    let mut mods = Vec::new();
    for i in 0..50 {
        let id = format!("endless_{i:02}");
        mods.push(make_mod(
            tmp.path(),
            &id,
            Some(10_000),
            r#"
                counter = 0
                fablex.task(function()
                    while true do
                        counter = counter + 1
                    end
                end)
            "#,
        ));
    }
    host.load_resolved_mods(&mods, None);

    for _ in 0..10 {
        let rep = host.run_frame(1.0 / 60.0);
        assert!(
            !rep.events
                .iter()
                .any(|e| matches!(e, FrameEvent::TickOverBudget { .. })),
            "endless tasks should pause, not overrun: {:?}",
            rep.events
        );
    }
    assert!(
        host.quarantined_mods().is_empty(),
        "no mod should be quarantined"
    );
}

#[test]
fn issue290_debounced_config_set_coalesces_flushes_on_reload_and_exit_and_survives_readonly() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_dir = tmp.path().join("_config");
    fs::create_dir_all(&cfg_dir).unwrap();

    // 1. Coalescing + flush on reload + flush on exit (drop).
    {
        let host = host_with_config_dir(&cfg_dir);
        host.set_config_write_debounce(Duration::from_millis(60));
        let m = make_mod(
            tmp.path(),
            "cfg_mod",
            None,
            r#"
                function set_val(n)
                    return fablex.config.set("counter", n)
                end
            "#,
        );
        fs::write(
            m.mod_dir.as_ref().unwrap().join("config.defaults.toml"),
            "counter = 0\n",
        )
        .unwrap();
        host.load_resolved_mods(&[m], None);

        // Hammer `config.set` across 250 calls over ~200 ms -> should coalesce to ~3-5 writes, not 250!
        let start = Instant::now();
        let mut last = 0;
        while start.elapsed() < Duration::from_millis(220) {
            last += 1;
            let code = format!("return fablex.config.set('counter', {last})");
            let v = host.eval_json_in_mod("cfg_mod", "c", &code).unwrap();
            assert_eq!(v, json!(last));
            std::thread::sleep(Duration::from_millis(2));
        }
        let writes = host.config_writes_completed();
        assert!(
            writes <= 12,
            "expected debounced writes (<= 12) for {last} calls, got {writes}"
        );

        // `set` immediately followed by `reload` must flush first and keep the new value.
        let expected_reload = last + 100;
        host.eval_json_in_mod(
            "cfg_mod",
            "c",
            &format!("fablex.config.set('counter', {expected_reload}); fablex.config.reload()"),
        )
        .unwrap();
        assert_eq!(
            host.eval_json_in_mod("cfg_mod", "c", "return fablex.config.get('counter')")
                .unwrap(),
            json!(expected_reload)
        );

        // Value set on the final frame right before host drops (clean exit) must land on disk.
        let final_val = expected_reload + 77;
        host.eval_json_in_mod(
            "cfg_mod",
            "c",
            &format!("fablex.config.set('counter', {final_val})"),
        )
        .unwrap();
        // Drop triggers `shutdown()` -> flushes pending writes.
    }

    let persisted = fs::read_to_string(cfg_dir.join("cfg_mod.toml")).unwrap();
    assert!(
        persisted.contains("counter ="),
        "expected persisted counter in cfg_mod.toml:\n{persisted}"
    );
    let parsed: toml::Value = toml::from_str(&persisted).unwrap();
    assert!(
        parsed["counter"].as_integer().unwrap() >= 177,
        "final value must be flushed on exit: {persisted}"
    );

    // 2. Unwritable settings folder (a regular file occupying the directory path):
    //    `set` succeeds in memory, logs FX-W414 ONCE, and does not quarantine the mod.
    let blocked_dir = tmp.path().join("blocked_is_a_file");
    fs::write(&blocked_dir, b"not a directory").unwrap();
    let host_ro = host_with_config_dir(&blocked_dir);
    host_ro.set_config_write_debounce(Duration::from_millis(20));
    let m_ro = make_mod(tmp.path(), "ro_mod", None, "");
    host_ro.load_resolved_mods(&[m_ro], None);

    for i in 1..=3 {
        let v = host_ro
            .eval_json_in_mod(
                "ro_mod",
                "c",
                &format!("return fablex.config.set('k', {i})"),
            )
            .unwrap();
        assert_eq!(v, json!(i));
        host_ro.flush_config_writes();
    }
    assert_eq!(
        host_ro
            .eval_json_in_mod("ro_mod", "c", "return fablex.config.get('k')")
            .unwrap(),
        json!(3)
    );
    assert_eq!(host_ro.mod_status("ro_mod"), Some(ModVmStatus::Active));
    let (logs, _) = host_ro.logs_since(0);
    let w414_count = logs
        .iter()
        .filter(|l| l.message.contains("FX-W414"))
        .count();
    assert_eq!(
        w414_count, 1,
        "expected exactly one FX-W414 warning for repeated failed writes: {logs:?}"
    );
}
