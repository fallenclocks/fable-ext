//! Frame runner: shared Lua budget, per-tick instruction limit, throttling, and the
//! `fablex.after` / `every` / `task` / `wait` scheduler.

use std::time::Duration;

use fablex_scene::{ErrorCode, LuaLimits};
use fablex_script::{FrameEvent, FrameSettings, ModVmStatus, ScriptHost, SupervisorPolicy};
use serde_json::json;

const DT: f32 = 1.0 / 60.0;

fn host() -> ScriptHost {
    let host = ScriptHost::with_mock_bridge();
    // Keep non-budget tests deterministic on CPU-contended CI runners; the
    // budget and throttle tests below opt into explicit FrameSettings.
    host.set_frame_settings(FrameSettings {
        budget: Duration::ZERO,
        slow_mod: Duration::ZERO,
        throttle_slow_mods: false,
    });
    host
}

fn load(host: &ScriptHost, id: &str, src: &str) {
    host.load_inline_mod(id, &format!("{id}.lua"), src, None, None)
        .unwrap();
}

fn eval(host: &ScriptHost, id: &str, expr: &str) -> serde_json::Value {
    host.eval_json_in_mod(id, "probe", &format!("return {expr}"))
        .unwrap()
}

#[test]
fn on_tick_gets_dt_and_timers_fire_on_schedule() {
    let host = host();
    load(
        &host,
        "timers",
        r#"
        ticks, total, once, every_n = 0, 0, 0, 0
        function on_tick(dt) ticks = ticks + 1; total = total + dt end
        fablex.after(0.05, function() once = once + 1 end)
        local id = fablex.every(0, function() every_n = every_n + 1 end)
        fablex.after(0.1, function() fablex.cancel(id) end)
        "#,
    );
    for _ in 0..12 {
        host.run_frame(DT);
    }
    assert_eq!(eval(&host, "timers", "ticks"), json!(12));
    assert_eq!(eval(&host, "timers", "once"), json!(1));
    // `every(0)` fires once per frame from the frame after it was made until cancelled
    // at 0.1 s (frame 6), never twice in one frame.
    let every = eval(&host, "timers", "every_n").as_i64().unwrap();
    assert!((5..=6).contains(&every), "every_n = {every}");
    let total = eval(&host, "timers", "total").as_f64().unwrap();
    assert!((total - 12.0 / 60.0).abs() < 1e-6);
    assert!(eval(&host, "timers", "fablex.now()").as_f64().unwrap() > 0.19);
}

#[test]
fn tasks_spread_work_across_frames() {
    let host = host();
    load(
        &host,
        "tasks",
        r#"
        coroutine = nil -- a mod replacing coroutine must not break or escape tasks
        steps, done = {}, false
        fablex.task(function()
            for i = 1, 3 do
                steps[#steps + 1] = i
                fablex.yield()
            end
            fablex.wait(0.05)
            done = true
        end)
        "#,
    );
    host.run_frame(DT);
    assert_eq!(eval(&host, "tasks", "#steps"), json!(1));
    host.run_frame(DT);
    host.run_frame(DT);
    assert_eq!(eval(&host, "tasks", "#steps"), json!(3));
    assert_eq!(eval(&host, "tasks", "done"), json!(false));
    for _ in 0..5 {
        host.run_frame(DT);
    }
    assert_eq!(eval(&host, "tasks", "done"), json!(true));
    let stats = host.frame_stats();
    let st = stats.iter().find(|s| s.mod_id == "tasks").unwrap();
    assert_eq!(st.tasks, 0, "finished task is cleaned up");
}

#[test]
fn wait_outside_a_task_is_an_error() {
    let host = host();
    load(&host, "nowait", "ok = pcall(fablex.wait, 1)");
    assert_eq!(eval(&host, "nowait", "ok"), json!(false));
    let err = host
        .exec_in_mod("nowait", "bad", "fablex.after(-1, function() end)")
        .unwrap_err();
    assert!(err.what.contains("seconds must be"), "{}", err.what);
}

#[test]
fn going_over_the_per_tick_limit_stops_the_frame_then_quarantines() {
    let host = host();
    let limits = LuaLimits {
        max_instructions_per_tick: 5_000,
        ..LuaLimits::default()
    };
    host.load_inline_mod(
        "heavy",
        "heavy.lua",
        r#"
        frames = 0
        function on_tick()
            frames = frames + 1
            local ok = pcall(function() local x = 0; for i = 1, 1e9 do x = x + i end end)
        end
        "#,
        Some(limits),
        None,
    )
    .unwrap();

    let first = host.run_frame(DT);
    assert!(
        first.events.iter().any(|e| matches!(
            e,
            FrameEvent::TickOverBudget { mod_id, limit: 5_000, strikes: 1, quarantined: false }
                if mod_id == "heavy"
        )),
        "{:?}",
        first.events
    );
    // A soft trip cannot be swallowed by pcall, and the mod keeps running.
    assert_eq!(host.mod_status("heavy"), Some(ModVmStatus::Active));
    assert_eq!(eval(&host, "heavy", "frames"), json!(1));

    host.run_frame(DT);
    let third = host.run_frame(DT);
    assert!(third.events.iter().any(|e| matches!(
        e,
        FrameEvent::TickOverBudget {
            strikes: 3,
            quarantined: false,
            ..
        }
    )));
    assert!(third.events.iter().any(|e| matches!(
        e,
        FrameEvent::ModSuspended {
            mod_id,
            until_frame: 603,
            ..
        } if mod_id == "heavy"
    )));
    // 3 strikes suspend the mod (until frame 603); while suspended it does not run.
    assert_eq!(host.mod_status("heavy"), Some(ModVmStatus::Suspended));
    for _ in 0..599 {
        host.run_frame(DT);
    }
    assert_eq!(host.mod_status("heavy"), Some(ModVmStatus::Suspended));
    assert_eq!(eval(&host, "heavy", "frames"), json!(3));

    // Frame 603: resumes and hits strike 1 of burst 2; 604 strike 2; 605 strike 3 -> suspended 1200 frames (until 1805).
    host.run_frame(DT);
    assert_eq!(host.mod_status("heavy"), Some(ModVmStatus::Active));
    host.run_frame(DT);
    host.run_frame(DT);
    assert_eq!(host.mod_status("heavy"), Some(ModVmStatus::Suspended));
    for _ in 0..1_199 {
        host.run_frame(DT);
    }
    assert_eq!(host.mod_status("heavy"), Some(ModVmStatus::Suspended));

    // Frame 1805: resumes; 3rd burst (frames 1805, 1806, 1807) -> quarantined with FX-E402!
    host.run_frame(DT);
    host.run_frame(DT);
    let final_rep = host.run_frame(DT);
    assert!(final_rep.events.iter().any(|e| matches!(
        e,
        FrameEvent::TickOverBudget {
            strikes: 3,
            quarantined: true,
            ..
        }
    )));
    assert_eq!(host.mod_status("heavy"), Some(ModVmStatus::Quarantined));
    let diag = host
        .diagnostics()
        .into_iter()
        .find(|d| d.code == ErrorCode::FxE402)
        .expect("FX-E402 for repeated overruns");
    assert!(
        diag.what.contains("per-frame instruction budget"),
        "{}",
        diag.what
    );
}

#[test]
fn single_script_error_keeps_running_and_storm_suspends_skips_pipelines_then_quarantines() {
    let host = host();
    host.load_inline_mod(
        "one_shot",
        "one_shot.lua",
        r#"
        ticks = 0
        function on_tick()
            ticks = ticks + 1
            if ticks == 1 then error("transient glitch") end
        end
        "#,
        None,
        None,
    )
    .unwrap();
    host.load_inline_mod(
        "stormy",
        "stormy.lua",
        r#"
        ticks = 0
        fablex.leases.acquire{ kind = "input" }
        fablex.pipeline("economy.price"):add(function() return 10 end)
        function on_tick()
            ticks = ticks + 1
            error("boom every frame")
        end
        "#,
        None,
        None,
    )
    .unwrap();

    // Frame 1: one_shot errors once, stormy errors once -> BOTH stay Active!
    host.run_frame(DT);
    assert_eq!(host.mod_status("one_shot"), Some(ModVmStatus::Active));
    assert_eq!(host.mod_status("stormy"), Some(ModVmStatus::Active));
    assert_eq!(host.leases().all().len(), 1);
    let ctx = fablex_bridge_api::HookContext::new(fablex_bridge_api::HookPoint::Tick);
    assert_eq!(
        host.evaluate_pipeline("economy.price", 100.0, &ctx).value,
        110.0
    );

    // Frames 2 & 3: one_shot runs cleanly; stormy hits strike 3 -> Suspended until frame 603,
    // its lease is released, and its pipeline contribution is skipped while suspended!
    host.run_frame(DT);
    host.run_frame(DT);
    assert_eq!(host.mod_status("one_shot"), Some(ModVmStatus::Active));
    assert_eq!(eval(&host, "one_shot", "ticks"), json!(3));
    assert_eq!(host.mod_status("stormy"), Some(ModVmStatus::Suspended));
    assert!(
        host.leases().all().is_empty(),
        "suspension must release leases"
    );
    assert_eq!(
        host.evaluate_pipeline("economy.price", 100.0, &ctx).value,
        100.0,
        "suspended mod's pipeline handlers must be skipped"
    );

    // Wait through the first 600-frame suspension (frames 4..=602).
    for _ in 4..=602 {
        host.run_frame(DT);
    }
    assert_eq!(host.mod_status("stormy"), Some(ModVmStatus::Suspended));
    assert_eq!(eval(&host, "stormy", "ticks"), json!(3));

    // Frame 603: stormy resumes (pipeline active again!), then errors on 603, 604, 605 ->
    // 2nd suspension doubles to 1200 frames (until frame 1805).
    host.run_frame(DT);
    assert_eq!(host.mod_status("stormy"), Some(ModVmStatus::Active));
    assert_eq!(
        host.evaluate_pipeline("economy.price", 100.0, &ctx).value,
        110.0,
        "resumed mod's pipeline must become active again"
    );
    host.run_frame(DT);
    host.run_frame(DT);
    assert_eq!(host.mod_status("stormy"), Some(ModVmStatus::Suspended));

    for _ in 606..=1804 {
        host.run_frame(DT);
    }
    assert_eq!(host.mod_status("stormy"), Some(ModVmStatus::Suspended));

    // Frames 1805, 1806, 1807: 3rd burst -> Quarantined!
    host.run_frame(DT);
    host.run_frame(DT);
    host.run_frame(DT);
    assert_eq!(host.mod_status("stormy"), Some(ModVmStatus::Quarantined));
    assert_eq!(
        host.evaluate_pipeline("economy.price", 100.0, &ctx).value,
        100.0
    );

    // Reloading resets BOTH the supervisor and frame counters (Appendix D finding #1).
    assert!(host
        .frame_stats()
        .iter()
        .any(|s| s.mod_id == "stormy" && s.runs > 0));
    host.reload_mod("stormy").unwrap();
    assert_eq!(host.mod_status("stormy"), Some(ModVmStatus::Active));
    assert!(
        !host.frame_stats().iter().any(|s| s.mod_id == "stormy"),
        "reload must clear previous frame counters"
    );
    assert_eq!(
        host.evaluate_pipeline("economy.price", 100.0, &ctx).value,
        110.0
    );
}

#[test]
fn per_tick_limit_does_not_apply_outside_frames() {
    let host = host();
    let limits = LuaLimits {
        max_instructions_per_tick: 1_000,
        ..LuaLimits::default()
    };
    // Boot-time work (and console calls) keep the larger per-call limit.
    host.load_inline_mod(
        "boot_heavy",
        "boot_heavy.lua",
        "local x = 0; for i = 1, 50000 do x = x + i end; total = x",
        Some(limits),
        None,
    )
    .unwrap();
    assert_eq!(host.mod_status("boot_heavy"), Some(ModVmStatus::Active));
}

fn load_with_limit(host: &ScriptHost, id: &str, per_tick: u64, src: &str) {
    let limits = LuaLimits {
        max_instructions_per_tick: per_tick,
        ..LuaLimits::default()
    };
    host.load_inline_mod(id, &format!("{id}.lua"), src, Some(limits), None)
        .unwrap();
}

fn overruns(report: &fablex_script::FrameReport) -> usize {
    report
        .events
        .iter()
        .filter(|e| matches!(e, FrameEvent::TickOverBudget { .. }))
        .count()
}

fn stats(host: &ScriptHost, id: &str) -> fablex_script::ModFrameStats {
    host.frame_stats()
        .into_iter()
        .find(|s| s.mod_id == id)
        .unwrap()
}

#[test]
fn a_long_task_pauses_at_the_limit_and_finishes() {
    let host = host();
    load(
        &host,
        "sum",
        "fablex.task(function()
            local n = 0
            for i = 1, 10000000 do n = n + i end
            total = n
        end)",
    );
    let mut frames = 0;
    while eval(&host, "sum", "total == nil") == json!(true) {
        assert_eq!(overruns(&host.run_frame(DT)), 0);
        frames += 1;
        assert!(frames < 1_000, "the task never finished");
    }
    assert_eq!(eval(&host, "sum", "total"), json!(50_000_005_000_000_i64));
    // Each of the ten million steps costs at least one of the 100,000 instructions a frame has.
    assert!(frames > 100, "{frames}");
    let st = stats(&host, "sum");
    assert_eq!((st.overruns, st.tasks), (0, 0));
    assert_eq!(st.task_pauses, frames - 1);
}

#[test]
fn a_paused_task_leaves_other_work_of_the_mod_alone() {
    let host = host();
    load_with_limit(
        &host,
        "busy",
        5_000,
        r#"
        progress, ticks, others, seen = 0, 0, 0, {}
        function on_tick() ticks = ticks + 1 end
        fablex.task(function() while true do progress = progress + 1 end end)
        fablex.task(function() while true do others = others + 1; fablex.yield() end end)
        fablex.hooks.on("tick", function() end)
        fablex.events.on("look", function()
            local n = 0
            for i = 1, 500 do n = n + i end
            seen[#seen + 1] = progress
        end)
        "#,
    );
    let mut before = 0;
    for frame in 1..=20 {
        assert_eq!(overruns(&host.run_frame(DT)), 0);
        host.event_bus().emit("look", &json!({})).unwrap();
        let seen = eval(&host, "busy", "seen[#seen]").as_u64().unwrap();
        assert!(seen > before, "no progress in frame {frame}");
        before = seen;
    }
    assert_eq!(eval(&host, "busy", "{ticks, #seen}"), json!([20, 20]));
    // The endless task uses up the first frame. After that both get a turn.
    assert_eq!(eval(&host, "busy", "others"), json!(19));
    assert_eq!(host.mod_status("busy"), Some(ModVmStatus::Active));
}

#[test]
fn a_handler_that_runs_after_a_pause_in_the_same_frame_is_no_overrun() {
    let host = host();
    load_with_limit(
        &host,
        "paused",
        5_000,
        r#"
        handled = 0
        fablex.task(function() while true do end end)
        fablex.events.on("later", function()
            for i = 1, 500 do handled = handled + 1 end
        end)
        "#,
    );
    // Runs after "paused" and calls its handler while the frame is still going.
    load(
        &host,
        "sender",
        "function on_tick() fablex.events.emit('later', {}) end",
    );
    for _ in 0..5 {
        assert_eq!(overruns(&host.run_frame(DT)), 0);
    }
    assert_eq!(eval(&host, "paused", "handled"), json!(2_500));
}

#[test]
fn a_task_is_stopped_where_lua_cannot_pause() {
    for (what, body) in [
        (
            "a comparator",
            "local t = {}
             for i = 1, 100 do t[i] = -i end
             table.sort(t, function(a, b) for i = 1, 200 do end return a < b end)",
        ),
        ("pcall", "pcall(function() while true do end end)"),
        (
            "a coroutine in the task",
            "coroutine.wrap(function() while true do end end)()",
        ),
    ] {
        let host = host();
        load_with_limit(
            &host,
            "stuck",
            5_000,
            &format!("fablex.task(function() {body}; finished = true end)"),
        );
        assert_eq!(overruns(&host.run_frame(DT)), 1, "{what}");
        assert_eq!(eval(&host, "stuck", "finished"), json!(null), "{what}");
        let st = stats(&host, "stuck");
        assert_eq!((st.overruns, st.tasks, st.task_pauses), (1, 0, 0), "{what}");
    }
}

#[test]
fn a_pause_never_yields_a_coroutine_the_mod_made() {
    let host = host();
    load_with_limit(
        &host,
        "generator",
        5_000,
        r#"
        got, wrong = 0, 0
        fablex.task(function()
            local next_value = coroutine.wrap(function()
                local i = 0
                while true do
                    i = i + 1
                    for _ = 1, 20 do end
                    coroutine.yield(i)
                end
            end)
            for want = 1, 2000 do
                if next_value() ~= want then wrong = wrong + 1 end
                got = got + 1
            end
        end)
        "#,
    );
    for _ in 0..200 {
        assert_eq!(overruns(&host.run_frame(DT)), 0);
    }
    assert_eq!(eval(&host, "generator", "{got, wrong}"), json!([2000, 0]));
    assert!(stats(&host, "generator").task_pauses > 10);
}

#[test]
fn a_task_pauses_before_an_equal_per_call_limit_quarantines_the_mod() {
    let host = host();
    let limits = LuaLimits {
        max_instructions_per_tick: 5_000,
        max_instructions_per_call: 5_000,
        ..LuaLimits::default()
    };
    let src = "fablex.task(function() while true do end end)";
    host.load_inline_mod("equal", "equal.lua", src, Some(limits), None)
        .unwrap();
    for _ in 0..10 {
        assert_eq!(overruns(&host.run_frame(DT)), 0);
    }
    assert_eq!(host.mod_status("equal"), Some(ModVmStatus::Active));
}

#[test]
fn many_endless_tasks_keep_every_mod_running() {
    let host = host();
    for i in 0..50 {
        load(
            &host,
            &format!("endless_{i}"),
            "n = 0; fablex.task(function() while true do n = n + 1 end end)",
        );
    }
    host.set_frame_settings(FrameSettings::default());
    for _ in 0..200 {
        assert_eq!(overruns(&host.run_frame(DT)), 0);
    }
    for i in 0..50 {
        let id = format!("endless_{i}");
        assert_eq!(host.mod_status(&id), Some(ModVmStatus::Active));
        assert!(eval(&host, &id, "n").as_u64().unwrap() > 0, "{id}");
        // One run is bounded by the per-tick limit, so the frame is too.
        let st = stats(&host, &id);
        assert_eq!(st.task_pauses, st.runs, "{id}");
    }
}

#[test]
fn shared_budget_defers_mods_and_keeps_game_time() {
    let host = host();
    host.set_frame_settings(FrameSettings {
        budget: Duration::from_nanos(1),
        slow_mod: Duration::ZERO,
        throttle_slow_mods: false,
    });
    for id in ["mod_a", "mod_b", "mod_c"] {
        load(
            &host,
            id,
            "runs, game_time = 0, 0\nfunction on_tick(dt) runs = runs + 1; game_time = game_time + dt end",
        );
    }
    // With a ~zero budget exactly one mod runs per frame, rotating through the load order.
    let mut deferred = 0;
    for _ in 0..6 {
        let r = host.run_frame(DT);
        assert_eq!(r.mods_run, 1);
        deferred += r.mods_deferred;
    }
    assert_eq!(deferred, 12);
    for id in ["mod_a", "mod_b", "mod_c"] {
        assert_eq!(eval(&host, id, "runs"), json!(2), "{id}");
    }
    // Deferred frames are handed over as a bigger dt, so no game time is lost.
    let a = eval(&host, "mod_a", "game_time").as_f64().unwrap();
    assert!((a - 4.0 / 60.0).abs() < 1e-6, "mod_a saw {a}");
    let c = eval(&host, "mod_c", "game_time").as_f64().unwrap();
    assert!((c - 6.0 / 60.0).abs() < 1e-6, "mod_c saw {c}");
}

#[test]
fn world_load_splits_tick_waits_but_keeps_delivery_history() {
    let host = host();
    host.set_frame_settings(FrameSettings {
        budget: Duration::from_nanos(1),
        slow_mod: Duration::ZERO,
        throttle_slow_mods: false,
    });
    for id in ["mod_a", "mod_b", "mod_c"] {
        load(&host, id, "function on_tick(dt) elapsed = dt end");
    }

    // A runs before load. Its longer frame leaves a distinct historical maximum.
    host.run_frame(3.0 * DT);
    host.begin_world_load();
    host.run_frame(DT); // B runs, C waits again in the new world.
    host.begin_world_ready();
    host.run_frame(DT); // C receives both new-world frames, including the wait before ready.

    let stats = host.frame_stats();
    let owner = stats.iter().find(|s| s.mod_id == "mod_c").unwrap();
    assert_eq!((owner.tick_calls, owner.tick_deferred), (1, 2));
    assert_eq!(owner.max_tick_wait_frames, 1);
    assert!((owner.max_tick_wait_seconds - f64::from(3.0 * DT)).abs() < 1e-6);
    assert!((owner.tick_seconds - f64::from(2.0 * DT)).abs() < 1e-6);
    assert_eq!(
        eval(&host, "mod_c", "elapsed").as_f64().unwrap(),
        owner.tick_seconds
    );
}

#[test]
fn shared_ticks_are_counted_even_when_ordinary_ticks_wait() {
    for budget in [Duration::ZERO, Duration::from_nanos(1)] {
        let host = host();
        host.set_frame_settings(FrameSettings {
            budget,
            slow_mod: Duration::ZERO,
            throttle_slow_mods: false,
        });
        let ids = ["mod_a", "mod_b", "mod_c"];
        for id in ids {
            load(
                &host,
                id,
                r#"
                hooks, ticks, elapsed = 0, 0, 0
                fablex.hooks.on("tick", function() hooks = hooks + 1 end)
                function on_tick(dt) ticks = ticks + 1; elapsed = elapsed + dt end
            "#,
            );
        }
        let deferred: usize = (0..6).map(|_| host.run_frame(DT).mods_deferred).sum();
        assert_eq!(deferred, if budget.is_zero() { 0 } else { 12 });
        let stats = host.frame_stats();
        for (index, id) in ids.into_iter().enumerate() {
            let owner = stats.iter().find(|s| s.mod_id == id).unwrap();
            let (calls, missed, gap, steps) = if budget.is_zero() {
                (6, 0, 0, 6)
            } else {
                (2, 4, 2, 4 + index)
            };
            assert_eq!(eval(&host, id, "ticks"), json!(calls));
            assert_eq!(eval(&host, id, "hooks"), json!(6));
            assert_eq!((owner.tick_calls, owner.shared_tick_calls), (calls, 6));
            assert_eq!((owner.tick_deferred, owner.tick_throttled), (missed, 0));
            assert_eq!(owner.max_tick_wait_frames, gap);
            assert!((owner.max_tick_wait_seconds - gap as f64 * f64::from(DT)).abs() < 1e-6);
            assert!((owner.tick_seconds - steps as f64 * f64::from(DT)).abs() < 1e-6);
            assert_eq!(
                eval(&host, id, "elapsed").as_f64().unwrap(),
                owner.tick_seconds
            );
            assert_eq!(owner.hook_calls, 0);
        }
    }
}

#[test]
fn tick_delivery_tracks_errors_and_excludes_missing_disabled_and_detached_callbacks() {
    let host = host();
    load(
        &host,
        "observer",
        r#"
        token = fablex.hooks.on("tick", function() error("shared failure") end)
        fablex.every(0, function() end)
    "#,
    );
    load(
        &host,
        "ordinary",
        "function on_tick() error('ordinary failure') end",
    );
    host.run_frame(DT);
    host.set_save_disabled_mods(["observer".to_owned(), "ordinary".to_owned()].into());
    host.run_frame(DT);
    let stats = host.frame_stats();
    let observer = stats.iter().find(|s| s.mod_id == "observer").unwrap();
    assert_eq!(
        (observer.shared_tick_calls, observer.shared_tick_errors),
        (1, 1)
    );
    assert_eq!(
        (
            observer.tick_calls,
            observer.tick_errors,
            observer.max_tick_wait_frames
        ),
        (0, 0, 0)
    );
    let ordinary = stats.iter().find(|s| s.mod_id == "ordinary").unwrap();
    assert_eq!((ordinary.tick_calls, ordinary.tick_errors), (1, 1));
    assert_eq!(ordinary.shared_tick_calls, 0);

    host.set_save_disabled_mods(Default::default());
    assert_eq!(
        eval(&host, "observer", "fablex.hooks.off(token)"),
        json!(true)
    );
    host.run_frame(DT);
    let observer = host
        .frame_stats()
        .into_iter()
        .find(|s| s.mod_id == "observer")
        .unwrap();
    assert_eq!(observer.shared_tick_calls, 1);
    host.reload_mod("observer").unwrap();
    host.run_frame(DT);
    let observer = host
        .frame_stats()
        .into_iter()
        .find(|s| s.mod_id == "observer")
        .unwrap();
    assert_eq!(
        (observer.shared_tick_calls, observer.shared_tick_errors),
        (1, 1)
    );
}

#[test]
fn shared_tick_cancellation_counts_only_handlers_reached_in_priority_order() {
    let host = host();
    load(
        &host,
        "chain",
        r#"
        seen = false
        fablex.hooks.on("tick", function() error("cancelled handler ran") end, 2)
        fablex.hooks.on("tick", function(ctx) ctx.data.marked = true end, 0)
        fablex.hooks.on("tick", function(ctx)
            seen = ctx.data.marked
            return "cancel"
        end, 1)
    "#,
    );
    host.run_frame(DT);
    assert_eq!(eval(&host, "chain", "seen"), json!(true));
    let stats = host.frame_stats();
    let st = stats.iter().find(|s| s.mod_id == "chain").unwrap();
    assert_eq!(
        (st.shared_tick_calls, st.shared_tick_errors, st.tick_calls),
        (2, 0, 0)
    );
}

#[test]
fn suspended_tick_listener_stops_counting_while_suspended() {
    let host = host();
    load(
        &host,
        "listener",
        r#"
        fablex.hooks.on("tick", function() error("listener failure") end)
    "#,
    );
    for _ in 0..4 {
        host.run_frame(DT);
    }
    assert_eq!(host.mod_status("listener"), Some(ModVmStatus::Suspended));
    let stats = host.frame_stats();
    let st = stats.iter().find(|s| s.mod_id == "listener").unwrap();
    assert_eq!((st.shared_tick_calls, st.shared_tick_errors), (3, 3));
    assert_eq!(st.tick_deferred, 0);
    let mut console = fablex_script::Console::new(std::sync::Arc::new(host));
    console.submit("perf");
    assert!(console
        .view()
        .lines
        .iter()
        .any(|line| line.text.contains("shared tick 3 (3 errors)")));
}

#[test]
fn slow_mods_are_throttled_and_profiled() {
    let host = host();
    host.set_frame_settings(FrameSettings {
        budget: Duration::ZERO,
        slow_mod: Duration::from_nanos(1),
        throttle_slow_mods: true,
    });
    load(
        &host,
        "slowpoke",
        "runs = 0\nfunction on_tick() runs = runs + 1 end",
    );
    load(&host, "idle", "-- no per-frame work");
    let mut events = Vec::new();
    for _ in 0..200 {
        events.extend(host.run_frame(DT).events);
    }
    assert!(
        events.iter().any(|e| matches!(
            e,
            FrameEvent::SlowMod { mod_id, interval: 2, .. } if mod_id == "slowpoke"
        )),
        "{events:?}"
    );
    let runs = eval(&host, "slowpoke", "runs").as_i64().unwrap();
    assert!(runs < 200, "throttled mod ran {runs} of 200 frames");

    let stats = host.frame_stats();
    let st = stats.iter().find(|s| s.mod_id == "slowpoke").unwrap();
    assert_eq!(st.interval, 2);
    assert!(st.avg_ms > 0.0 && st.runs as i64 == runs);
    assert_eq!(st.tick_calls, runs as u64);
    assert_eq!(st.tick_throttled, 200 - st.tick_calls);
    assert_eq!(st.tick_deferred, 0);
    assert_eq!(st.max_tick_wait_frames, 1);
    assert!((st.max_tick_wait_seconds - f64::from(DT)).abs() < 1e-6);
    host.set_frame_settings(FrameSettings {
        budget: Duration::ZERO,
        slow_mod: Duration::from_secs(10),
        throttle_slow_mods: true,
    });
    for _ in 0..1200 {
        host.run_frame(DT);
    }
    let recovered = host
        .frame_stats()
        .into_iter()
        .find(|s| s.mod_id == "slowpoke")
        .unwrap();
    assert_eq!(recovered.interval, 1);
    assert_eq!(recovered.tick_calls + recovered.tick_throttled, 1400);
    assert_eq!(recovered.max_tick_wait_frames, 1);
    // Mods with nothing to do each frame are never called or charged.
    assert!(stats.iter().all(|s| s.mod_id != "idle"));
    assert!(host
        .logs()
        .iter()
        .any(|l| l.mod_id == "slowpoke" && l.message.starts_with("FX-W411")));
}

#[test]
fn pending_timer_cap_is_enforced() {
    let host = host();
    load(&host, "flood", "");
    let res = host.eval_json_in_mod(
        "flood",
        "flood",
        r#"
        local ok, err = pcall(function()
            for i = 1, 20000 do fablex.after(60, function() end) end
        end)
        return tostring(err)
        "#,
    );
    let msg = res.unwrap().as_str().unwrap_or_default().to_owned();
    assert!(msg.contains("too many pending"), "{msg}");
}

#[test]
fn world_work_expires_but_session_deadlines_survive_loads() {
    for loads in [0, 1, 3] {
        let host = host();
        load(
            &host,
            "slots",
            r#"
            history = ""
            local function mark(s) history = history .. s end
            fablex.after(0.5, function() mark("A") end, "world")
            fablex.after(0.5, function() mark("B") end, "session")
            fablex.after(0.5, function() mark("C") end)
            old = fablex.every(0, function() mark("D") end, "world")
            fablex.task(function() mark("E"); fablex.yield(); mark("F") end, "world")
            fablex.task(function() fablex.wait(0.25); mark("G") end, "session")
            function on_load()
                local id = fablex.after(0, function() mark("H") end, "world")
                assert(id ~= old and not fablex.cancel(old))
            end
        "#,
        );
        host.begin_world_ready();
        host.run_frame(0.25);
        assert_eq!(eval(&host, "slots", "history"), json!("DE"));
        for _ in 0..loads {
            host.begin_world_load();
            assert!(host.dispatch_lifecycle_global("on_load", None).is_empty());
            host.begin_world_ready();
        }
        host.run_frame(0.25);
        // The late repeat is due before the half-second timers.
        let expected = if loads == 0 { "DEDABCFG" } else { "DEHBCG" };
        assert_eq!(eval(&host, "slots", "history"), json!(expected));
        assert_eq!(eval(&host, "slots", "fablex.now()"), json!(0.5));
    }
}

#[test]
fn reload_between_load_and_ready_waits_for_the_new_world() {
    let host = host();
    load(
        &host,
        "waiting",
        r#"
        ready, fired = 0, 0
        function on_world_ready()
            ready = ready + 1
            fablex.after(0, function() fired = fired + 1 end, "world")
        end
    "#,
    );
    host.begin_world_ready();
    assert!(host
        .dispatch_lifecycle_global("on_world_ready", None)
        .is_empty());
    host.begin_world_load();
    assert!(host.dispatch_lifecycle_global("on_load", None).is_empty());
    host.reload_mod("waiting").unwrap();
    host.run_frame(DT);
    assert_eq!(eval(&host, "waiting", "{ready, fired}"), json!([0, 0]));
    host.begin_world_ready();
    assert!(host
        .dispatch_lifecycle_global("on_world_ready", None)
        .is_empty());
    host.run_frame(DT);
    assert_eq!(eval(&host, "waiting", "{ready, fired}"), json!([1, 1]));
}

#[test]
fn standalone_ready_and_reload_have_distinct_lifetimes() {
    let host = host();
    for id in ["first", "second"] {
        load(
            &host,
            id,
            r#"
            seen = ""
            local function schedule(name)
                fablex.after(0, function() seen = seen .. name end, "world")
            end
            function on_init() schedule("I") end
            function on_world_ready() schedule("R") end
            function on_reload() schedule("N") end
        "#,
        );
    }
    assert!(host.dispatch_lifecycle_global("on_init", None).is_empty());
    host.begin_world_ready();
    assert!(host
        .dispatch_lifecycle_global("on_world_ready", None)
        .is_empty());
    host.reload_mod("first").unwrap();
    host.run_frame(DT);
    assert_eq!(eval(&host, "first", "seen"), json!("IRN"));
    assert_eq!(eval(&host, "second", "seen"), json!("IR"));
    host.begin_world_ready();
    assert!(host
        .dispatch_lifecycle_global("on_world_ready", None)
        .is_empty());
    host.begin_world_ready();
    assert!(host
        .dispatch_lifecycle_global("on_world_ready", None)
        .is_empty());
    host.run_frame(DT);
    assert_eq!(eval(&host, "second", "seen"), json!("IRR"));
}

#[test]
fn a_failed_world_task_releases_its_token_and_leaves_later_work_due() {
    let host = host();
    load(
        &host,
        "failed_task",
        r#"
        done = false
        fablex.task(function() error("task failed") end, "world")
        fablex.task(function() done = true end, "session")
    "#,
    );
    host.run_frame(DT);
    assert_eq!(host.frame_stats()[0].tasks, 1);
    host.begin_world_load();
    host.run_frame(DT);
    assert_eq!(eval(&host, "failed_task", "done"), json!(true));
    assert_eq!(host.frame_stats()[0].tasks, 0);
}

#[test]
fn scopes_reject_invalid_values_and_callbacks_can_cancel_and_reschedule() {
    let host = host();
    load(
        &host,
        "recursive",
        r#"
        local function noop() end
        assert(not pcall(fablex.after, 0, noop, "save"))
        assert(not pcall(fablex.every, 0, noop, false))
        assert(not pcall(fablex.task, noop, {}))
        n = 0
        local id
        id = fablex.every(0, function()
            assert(fablex.cancel(id))
            n = n + 1
            fablex.after(0, function() n = n + 2 end, "world")
        end, "session")
    "#,
    );
    for dt in [f32::NAN, f32::INFINITY, -1.0, f32::MAX] {
        host.run_frame(dt);
    }
    assert_eq!(
        eval(&host, "recursive", "fablex.now() == 0 and n == 0"),
        json!(true)
    );
    host.run_frame(DT);
    assert_eq!(eval(&host, "recursive", "n"), json!(1));
    host.run_frame(DT);
    assert_eq!(eval(&host, "recursive", "n"), json!(3));
}

#[test]
fn transition_resets_deferred_time_without_restarting_rotation() {
    let host = host();
    host.set_frame_settings(FrameSettings {
        budget: Duration::from_nanos(1),
        slow_mod: Duration::ZERO,
        throttle_slow_mods: false,
    });
    for id in ["mod_a", "mod_b"] {
        load(&host, id, "function on_tick(dt) last = dt end");
    }
    assert_eq!(host.run_frame(0.5).mods_deferred, 1);
    host.begin_world_load();
    host.run_frame(0.25);
    assert_eq!(eval(&host, "mod_b", "last"), json!(0.25));
    assert_eq!(eval(&host, "mod_a", "last"), json!(0.5));
}

#[test]
fn shared_hooks_spend_one_allowance_and_one_strike_per_frame() {
    for (hooks, iterations, trips) in [
        (1, 1_500, false),
        (3, 1_500, true),
        (1, 4_500, true),
        (3, 12_000, true),
    ] {
        let host = host();
        host.load_inline_mod(
            "busy",
            "busy.lua",
            &format!(
                r#"
            done, ticks = 0, 0
            for n = 1, {hooks} do
                fablex.hooks.on("tick", function()
                    local sum = 0
                    for i = 1, {iterations} do sum = sum + i end
                    done = done + 1
                end)
            end
            function on_tick() ticks = ticks + 1 end
        "#
            ),
            Some(LuaLimits {
                max_instructions_per_tick: 5_000,
                ..Default::default()
            }),
            None,
        )
        .unwrap();
        load(
            &host,
            "control",
            r#"
            n = 0
            fablex.hooks.on("tick", function() n = n + 1 end)
            function on_tick() n = n + 1 end
        "#,
        );
        for frame in 1..=3 {
            let report = host.run_frame(DT);
            let strikes: Vec<_> = report
                .events
                .iter()
                .filter_map(|e| match e {
                    FrameEvent::TickOverBudget {
                        mod_id, strikes, ..
                    } => {
                        assert_eq!(mod_id, "busy");
                        Some(*strikes)
                    }
                    _ => None,
                })
                .collect();
            if trips {
                assert_eq!(strikes, [frame], "hooks={hooks} iterations={iterations}");
            } else {
                assert!(strikes.is_empty());
            }
            assert_eq!(
                host.mod_status("busy"),
                Some(if trips && frame == 3 {
                    ModVmStatus::Suspended
                } else {
                    ModVmStatus::Active
                })
            );
            assert_eq!(eval(&host, "control", "n"), json!(2 * frame));
            assert_eq!(
                eval(&host, "busy", "ticks"),
                json!(if trips { 0 } else { frame })
            );
        }
        if hooks == 3 && iterations == 1_500 {
            assert_eq!(eval(&host, "busy", "done"), json!(3));
        }
    }
}

#[test]
fn exhausted_owner_resumes_due_work_and_elapsed_time_next_frame() {
    let host = host();
    host.load_inline_mod(
        "busy",
        "busy.lua",
        r#"
        initial, timer, task, elapsed = true, 0, 0, 0
        fablex.after(0, function() timer = timer + 1 end)
        fablex.task(function() task = task + 1 end)
        fablex.events.on("busy.work", function()
            local n = 0
            for i = 1, 12000 do n = n + i end
        end)
        fablex.hooks.on("tick", function()
            if initial then
                initial = false
                pcall(function() fablex.events.emit("busy.work", {}) end)
            end
        end)
        function on_tick(dt) elapsed = elapsed + dt end
    "#,
        Some(LuaLimits {
            max_instructions_per_tick: 5_000,
            ..Default::default()
        }),
        None,
    )
    .unwrap();
    let report = host.run_frame(0.25);
    assert_eq!(report.mods_deferred, 0);
    assert_eq!(
        report
            .events
            .iter()
            .filter(|e| matches!(e, FrameEvent::TickOverBudget { .. }))
            .count(),
        1
    );
    assert_eq!(
        eval(&host, "busy", "{timer,task,elapsed}"),
        json!([0, 0, 0])
    );
    // Work outside run_frame still uses its own hard per-call allowance.
    host.exec_in_mod("busy", "outside", "local n=0; for i=1,12000 do n=n+i end")
        .unwrap();
    host.run_frame(0.25);
    assert_eq!(
        eval(&host, "busy", "{timer,task,elapsed}"),
        json!([1, 1, 0.5])
    );
    for _ in 2..600 {
        assert!(!host
            .run_frame(DT)
            .events
            .iter()
            .any(|e| matches!(e, FrameEvent::BudgetExceeded { .. })));
    }
}

#[test]
fn nested_tick_trip_stops_the_emitter_without_consuming_due_work() {
    let host = host();
    host.load_inline_mod(
        "busy",
        "busy.lua",
        r#"
        tick, timer, task, leaked = 0, 0, 0, false
        fablex.after(0, function() timer = timer + 1 end)
        fablex.task(function() task = task + 1 end)
        fablex.events.on("busy.work", function()
            local n = 0
            for i = 1, 12000 do n = n + i end
        end)
        function on_tick()
            tick = tick + 1
            if tick == 1 then
                fablex.events.emit("busy.work", {})
                leaked = true
            end
        end
    "#,
        Some(LuaLimits {
            max_instructions_per_tick: 5000,
            ..Default::default()
        }),
        None,
    )
    .unwrap();
    let first = host.run_frame(DT);
    assert_eq!(
        first
            .events
            .iter()
            .filter(|e| matches!(e, FrameEvent::TickOverBudget { .. }))
            .count(),
        1
    );
    assert_eq!(
        eval(&host, "busy", "{tick,timer,task,leaked}"),
        json!([1, 0, 0, false])
    );
    host.run_frame(DT);
    assert_eq!(
        eval(&host, "busy", "{tick,timer,task,leaked}"),
        json!([2, 1, 1, false])
    );
}

#[test]
fn timer_and_tick_have_independent_hard_but_shared_soft_limits() {
    let host = host();
    host.load_inline_mod(
        "two",
        "two.lua",
        r#"
        function work()
            local n = 0
            for i = 1, 1500 do n = n + i end
        end
        function on_tick() work() end
        fablex.after(0, work)
    "#,
        Some(LuaLimits {
            max_instructions_per_call: 5000,
            max_instructions_per_tick: 5000,
            ..Default::default()
        }),
        None,
    )
    .unwrap();
    let report = host.run_frame(DT);
    assert!(report
        .events
        .iter()
        .any(|e| matches!(e, FrameEvent::TickOverBudget { strikes: 1, .. })));
    assert_eq!(host.mod_status("two"), Some(ModVmStatus::Active));
}

#[test]
fn short_coroutines_cannot_hide_below_the_main_hook_interval() {
    for launch in [
        "fablex.task(work)",
        "coroutine.wrap(work)()",
        "coroutine.resume(coroutine.create(work))",
    ] {
        let host = host();
        host.load_inline_mod(
            "many",
            "many.lua",
            &format!(
                r#"
            done = 0
            function work()
                local n = 0
                for i = 1,100 do n = n + i end
                done = done + 1
            end
            local queued = false
            function on_tick()
                if queued then return end
                queued = true
                for i = 1,64 do {launch} end
            end
        "#
            ),
            Some(LuaLimits {
                max_instructions_per_tick: 5000,
                ..Default::default()
            }),
            None,
        )
        .unwrap();
        if launch == "fablex.task(work)" {
            // Tasks started inside on_tick wake at now + 1 microsecond.
            let queued = host.run_frame(DT);
            assert!(!queued
                .events
                .iter()
                .any(|e| matches!(e, FrameEvent::TickOverBudget { .. })));
            assert_eq!(eval(&host, "many", "done"), json!(0));
        }
        let report = host.run_frame(DT);
        let is_task = launch == "fablex.task(work)";
        assert_eq!(overruns(&report), usize::from(!is_task), "{launch}");
        assert!((1..64).contains(&eval(&host, "many", "done").as_u64().unwrap()));
        if is_task {
            // The tasks that found no room run in the next frames.
            for _ in 0..20 {
                assert_eq!(overruns(&host.run_frame(DT)), 0);
            }
            assert_eq!(eval(&host, "many", "done"), json!(64));
        }
        assert_eq!(host.mod_status("many"), Some(ModVmStatus::Active));
    }
}

#[test]
fn slow_run_consumes_the_nested_soft_trip_once() {
    let host = host();
    host.load_inline_mod(
        "slow",
        "slow.lua",
        r#"
        ticks = 0
        fablex.events.on("slow.work", function()
            local n = 0
            for i = 1,12000 do n = n + i end
        end)
        fablex.events.on("outer", function()
            fablex.events.emit("slow.work", {})
        end)
        function on_tick()
            ticks = ticks + 1
            if ticks == 1 then fablex.events.emit("outer", {}) end
        end
        "#,
        Some(LuaLimits {
            max_instructions_per_tick: 5000,
            max_run_ms: Some(100),
            ..Default::default()
        }),
        None,
    )
    .unwrap();
    // This observer runs after the nested Lua listener has exhausted its allowance.
    host.event_bus()
        .subscribe(
            "observer",
            "slow.work",
            std::sync::Arc::new(|_, _| {
                std::thread::sleep(Duration::from_millis(125));
            }),
        )
        .unwrap();
    for _ in 0..2 {
        let report = host.run_frame(DT);
        assert!(!report
            .events
            .iter()
            .any(|e| matches!(e, FrameEvent::TickOverBudget { .. })));
    }
    assert_eq!(
        host.logs()
            .iter()
            .filter(|l| l.mod_id == "slow"
                && l.level == "error"
                && l.message.contains("max_run_ms"))
            .count(),
        1
    );
    assert_eq!(eval(&host, "slow", "ticks"), json!(2));
}

#[test]
fn interop_rethrows_the_callers_nested_trip_after_a_successful_provider() {
    for call in [
        r#"fablex.interop.call("service/api", "run")"#,
        r#"fablex.interop.get("service/api"):run()"#,
        r#"coroutine.wrap(function() fablex.interop.get("service/api"):run() end)()"#,
    ] {
        let host = host();
        load(
            &host,
            "service",
            r#"
            completed = false
            local function run()
                fablex.events.emit("service.work", {})
                completed = true
                return true
            end
            fablex.interop.provide("api", "1.0.0", {run = run})
        "#,
        );
        host.load_inline_mod(
            "caller",
            "caller.lua",
            &format!(
                r#"
            leaked, ticks = false, 0
            fablex.events.on("service.work", function()
                local n = 0
                for i = 1,12000 do n = n + i end
            end)
            function on_tick()
                ticks = ticks + 1
                if ticks == 1 then
                    {call}
                    leaked = true
                end
            end
        "#
            ),
            Some(LuaLimits {
                max_instructions_per_tick: 5000,
                ..Default::default()
            }),
            None,
        )
        .unwrap();
        let report = host.run_frame(DT);
        assert!(report.events.iter().any(|e| matches!(e, FrameEvent::TickOverBudget {mod_id, strikes: 1, ..} if mod_id == "caller")), "{call}: {:?}", report.events);
        assert_eq!(eval(&host, "service", "completed"), json!(true), "{call}");
        host.run_frame(DT);
        assert_eq!(
            eval(&host, "caller", "{leaked, ticks}"),
            json!([false, 2]),
            "{call}"
        );
    }
}

#[test]
fn tick_lookup_never_runs_a_global_index_metamethod() {
    let host = host();
    host.load_inline_mod(
        "lookup",
        "lookup.lua",
        r#"
        lookups = 0
        local first = true
        fablex.hooks.on("tick", function()
            if first then
                first = false
                local n = 0
                for i = 1,12000 do n = n + i end
            end
        end)
        setmetatable(_G, {__index = function(_, key)
            if key == "on_tick" then lookups = lookups + 1 end
        end})
    "#,
        Some(LuaLimits {
            max_instructions_per_tick: 5000,
            ..Default::default()
        }),
        None,
    )
    .unwrap();
    assert!(host
        .run_frame(DT)
        .events
        .iter()
        .any(|e| matches!(e, FrameEvent::TickOverBudget { .. })));
    host.run_frame(DT);
    assert_eq!(eval(&host, "lookup", "lookups"), json!(0));
}

#[test]
fn exhausted_contract_provider_gets_one_strike_and_the_next_provider_answers() {
    let host = host();
    host.load_inline_mod(
        "busy",
        "busy.lua",
        r#"
        fablex.contracts.provide("contract.heat_source", function()
            local n = 0
            for i = 1,12000 do n = n + i end
            return false
        end)
    "#,
        Some(LuaLimits {
            max_instructions_per_tick: 5000,
            ..Default::default()
        }),
        None,
    )
    .unwrap();
    load(
        &host,
        "healthy",
        r#"
        fablex.contracts.provide("contract.heat_source", function() return true end)
    "#,
    );
    load(
        &host,
        "caller",
        r#"
        function on_tick()
            answer = fablex.contracts.ask("contract.heat_source", {})
        end
    "#,
    );
    let report = host.run_frame(DT);
    let strikes: Vec<_> = report
        .events
        .iter()
        .filter_map(|event| match event {
            FrameEvent::TickOverBudget {
                mod_id, strikes, ..
            } => Some((mod_id.as_str(), *strikes)),
            _ => None,
        })
        .collect();
    assert_eq!(strikes, [("busy", 1)]);
    assert_eq!(eval(&host, "caller", "answer"), json!(true));
    assert!(!host
        .logs()
        .iter()
        .any(|l| l.mod_id == "busy" && l.level == "error"));
    assert_eq!(host.mod_status("busy"), Some(ModVmStatus::Active));
}

#[test]
fn repeated_manual_resumes_spend_the_frame_allowance_and_leave_peers_running() {
    let host = host();
    host.load_inline_mod(
        "busy",
        "busy.lua",
        r#"
        resumed, leaked = 0, false
        local worker = coroutine.create(function()
            while true do
                local n = 0
                for i = 1,60 do n = n + i end
                resumed = resumed + 1
                coroutine.yield()
            end
        end)
        function on_tick()
            for i = 1,100 do coroutine.resume(worker) end
            leaked = true
        end
    "#,
        Some(LuaLimits {
            max_instructions_per_tick: 5000,
            ..Default::default()
        }),
        None,
    )
    .unwrap();
    load(
        &host,
        "peer",
        r#"
        ticks, tasks = 0, 0
        function on_tick() ticks = ticks + 1 end
        fablex.task(function()
            tasks = tasks + 1
            fablex.wait(0)
            tasks = tasks + 1
        end)
    "#,
    );
    let first = host.run_frame(DT);
    assert!(first.events.iter().any(
        |e| matches!(e, FrameEvent::TickOverBudget {mod_id, strikes: 1, ..} if mod_id == "busy")
    ));
    assert_eq!(
        eval(
            &host,
            "busy",
            "resumed > 0 and resumed < 100 and not leaked"
        ),
        json!(true)
    );
    assert_eq!(eval(&host, "peer", "{ticks, tasks}"), json!([1, 1]));
    host.run_frame(DT);
    assert_eq!(eval(&host, "peer", "{ticks, tasks}"), json!([2, 2]));
}

#[test]
fn cumulative_budget_starvation_reports_wait_frames_and_contributors() {
    let host = ScriptHost::with_mock_bridge();
    // Very tight shared budget (1 us) with high slow_mod threshold (100 ms) so no single mod
    // triggers FX-W411, yet 15 ticking mods starve across frames (AUD-15).
    host.set_frame_settings(FrameSettings {
        budget: Duration::from_micros(1),
        slow_mod: Duration::from_millis(100),
        throttle_slow_mods: true,
    });
    for i in 0..15 {
        load(
            &host,
            &format!("mod_{i:02}"),
            "function on_tick() local s = 0; for j = 1, 200 do s = s + j end end",
        );
    }

    let mut saw_starved = None;
    for _ in 0..120 {
        let rep = host.run_frame(DT);
        for ev in rep.events {
            if let FrameEvent::BudgetExceeded {
                max_wait_frames,
                starved,
                top_contributors,
                ..
            } = ev
            {
                if starved {
                    saw_starved = Some((max_wait_frames, top_contributors));
                }
            }
        }
        if saw_starved.is_some() {
            break;
        }
    }
    let (max_wait, contributors) =
        saw_starved.expect("expected BudgetExceeded with starved=true under saturated budget");
    assert!(
        max_wait >= 10,
        "expected max_wait_frames >= 10, got {max_wait}"
    );
    assert!(
        !contributors.is_empty() && contributors.len() <= 3,
        "expected 1..=3 top contributors, got {contributors:?}"
    );

    // Once contention drops to 3 mods (max wait = 2 frames under 1 ns budget), the next
    // BudgetExceeded reporting window must clear `starved` instead of staying latched forever.
    for i in 3..15 {
        host.unload_mod(&format!("mod_{i:02}"));
    }
    // Drain any in-progress wait streaks on the remaining 3 mods, then run across
    // `BUDGET_REPORT_INTERVAL_FRAMES` (600) so the post-recovery window emits.
    for _ in 0..5 {
        host.run_frame(DT);
    }
    let mut saw_recovered = None;
    for _ in 0..700 {
        let rep = host.run_frame(DT);
        for ev in rep.events {
            if let FrameEvent::BudgetExceeded {
                max_wait_frames,
                starved,
                ..
            } = ev
            {
                saw_recovered = Some((max_wait_frames, starved));
            }
        }
    }
    let (recovered_wait, still_starved) =
        saw_recovered.expect("expected subsequent BudgetExceeded report");
    assert!(
        !still_starved && recovered_wait < 10,
        "expected starved=false after contention cleared, got starved={still_starved}, max_wait_frames={recovered_wait}"
    );
}

/// A script that was suspended when the player loaded a save hears of it once it runs again, but
/// not while a later save is still loading.
#[test]
fn a_suspended_script_gets_the_world_ready_it_missed() {
    let host = host();
    host.set_supervisor_policy(SupervisorPolicy {
        window_frames: 600,
        strikes_to_suspend: 1,
        suspend_frames: 10,
        max_suspensions: 5,
        forgive_frames: 36_000,
    });
    load(
        &host,
        "sleeper",
        r#"
        log, fail = {}, false
        function on_world_ready() log[#log + 1] = "world" end
        function on_tick()
            if fail then fail = false error("boom") end
            if log[#log] ~= "tick" then log[#log + 1] = "tick" end
        end
        "#,
    );
    let frames = |n: u32| {
        for _ in 0..n {
            host.run_frame(DT);
        }
    };
    let suspend = || {
        eval(&host, "sleeper", "(function() fail = true end)()");
        frames(1);
        assert_eq!(host.mod_status("sleeper"), Some(ModVmStatus::Suspended));
    };
    let log = || eval(&host, "sleeper", "table.concat(log, ' ')");

    suspend();
    host.play_world_ready();
    frames(9);
    assert_eq!(log(), json!(""), "still suspended");
    frames(2);
    assert_eq!(log(), json!("world tick"));

    // The player loads another save, and the script resumes during the loading screen. The second
    // suspension lasts twice as long.
    suspend();
    host.play_world_ready();
    host.begin_world_load();
    frames(21);
    assert_eq!(host.mod_status("sleeper"), Some(ModVmStatus::Active));
    assert_eq!(log(), json!("world tick"));
    host.play_world_ready();
    frames(1);
    assert_eq!(log(), json!("world tick world tick"));
}

/// Handlers of the event and `on_shutdown` both run, and mods cannot send the event themselves.
#[test]
fn the_game_closing_event_reaches_scripts_and_cannot_be_faked() {
    let host = host();
    load(
        &host,
        "closer",
        r#"
        log = {}
        fablex.events.on("fablex.game.closing", function() log[#log + 1] = "event" end)
        function on_shutdown() log[#log + 1] = "shutdown" end
        "#,
    );
    let refused = |topic: &str| {
        let out = host
            .eval_json_in_mod(
                "closer",
                "probe",
                &format!(
                    "local ok, err = pcall(fablex.events.emit, '{topic}', {{}})
                     return {{ ok, tostring(err) }}"
                ),
            )
            .unwrap();
        let refused = out[0] == json!(false);
        if refused {
            assert!(out[1].as_str().unwrap().contains("reserved"), "{out}");
        }
        refused
    };
    for topic in [
        "fablex.game.closing",
        "fablex.game.loaded",
        "fablex.game.saving",
        "fablex.quest.transition",
        "fablex.anything",
        "config.changed",
        "world.time_skipped",
        "actor.died",
    ] {
        assert!(refused(topic), "{topic}");
    }
    for topic in [
        "closer.done",
        "fablex.quest.event",
        "fablex.bench.result",
        "fablex.selftest.result",
        "fablex_tools.ready",
        "config.changed_by_me",
    ] {
        assert!(!refused(topic), "{topic}");
    }
    assert_eq!(eval(&host, "closer", "#log"), json!(0));

    host.game_closing();
    assert_eq!(
        eval(&host, "closer", "table.concat(log, ' ')"),
        json!("event shutdown")
    );
}
