//! Frame runner: shared Lua budget, per-tick instruction limit, throttling, and the
//! `fablex.after` / `every` / `task` / `wait` scheduler.

use std::time::Duration;

use fablex_scene::{ErrorCode, LuaLimits};
use fablex_script::{FrameEvent, FrameSettings, ModVmStatus, ScriptHost};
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

#[test]
fn a_runaway_task_is_stopped_not_frozen() {
    let host = host();
    let limits = LuaLimits {
        max_instructions_per_tick: 5_000,
        ..LuaLimits::default()
    };
    host.load_inline_mod(
        "spin",
        "spin.lua",
        "fablex.task(function() while true do end end)",
        Some(limits),
        None,
    )
    .unwrap();
    let report = host.run_frame(DT);
    assert!(report
        .events
        .iter()
        .any(|e| matches!(e, FrameEvent::TickOverBudget { .. })));
    // The stopped coroutine is dead and gets cleaned up on the next frame.
    host.run_frame(DT);
    let stats = host.frame_stats();
    assert_eq!(stats.iter().find(|s| s.mod_id == "spin").unwrap().tasks, 0);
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
