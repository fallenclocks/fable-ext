//! Opt-in, host-only delivery checks. Durations are observations, never pass criteria.
use std::sync::Arc;
use std::time::{Duration, Instant};

use fablex_bridge_api::{MockActorSpec, MockEngineBridge};
use fablex_script::{FrameEvent, ModFrameStats, ModVmStatus, ScriptHost, ScriptHostOptions};
use serde_json::{json, Value};

const DT: f32 = 1.0 / 60.0;
const HZ: usize = 60;
const WARM: usize = 120;
const TICK: &str = r#"
    calls, elapsed, last = 0, 0, 0
    function on_tick(dt)
        calls, elapsed, last = calls + 1, elapsed + dt, fablex.now()
    end
"#;

fn load(host: &ScriptHost, id: &str, lua: &str) {
    host.load_inline_mod(id, "fixture.lua", lua, None, None)
        .unwrap();
}

fn probe(host: &ScriptHost, id: &str, code: &str) -> Value {
    host.eval_json_in_mod(id, "probe", code).unwrap()
}

fn stats_for<'a>(stats: &'a [ModFrameStats], id: &str) -> &'a ModFrameStats {
    stats.iter().find(|s| s.mod_id == id).unwrap()
}

// Reconcile independent Lua observations with host accounting, including the
// outstanding tail when the last frame did not service an ordinary tick.
fn check_ticks(host: &ScriptHost, stats: &[ModFrameStats], count: usize, frames: usize) -> Value {
    let mut calls = 0;
    let mut worst = 0;
    let mut pending = 0;
    for i in 0..count {
        let id = format!("tick_{i}");
        let st = stats_for(stats, &id);
        assert_eq!(host.mod_status(&id), Some(ModVmStatus::Active));
        let values = probe(host, &id, "return {calls, elapsed, last}");
        assert_eq!(values[0], st.tick_calls);
        assert!(st.tick_calls > 0 && st.tick_errors == 0);
        assert_eq!(
            st.tick_calls + st.tick_deferred + st.tick_throttled,
            frames as u64
        );
        assert!((values[1].as_f64().unwrap() - st.tick_seconds).abs() < 1e-6);
        // fablex.now uses the frame duration rounded to whole microseconds.
        let last = (values[2].as_f64().unwrap() * 1e6 / 16667.0).round() as u64;
        if count == 20 {
            assert!(last > WARM as u64, "{id} stopped at warmup");
        }
        assert!((st.tick_seconds - last as f64 * f64::from(DT)).abs() < 1e-6);
        assert!(
            (st.max_tick_wait_seconds - st.max_tick_wait_frames as f64 * f64::from(DT)).abs()
                < 1e-6
        );
        assert!(frames as u64 - last <= st.max_tick_wait_frames);
        pending += frames as u64 - last;
        worst = worst.max(st.max_tick_wait_frames);
        calls += st.tick_calls;
    }
    json!({"owners":count,"calls":calls,"missed":frames*count-calls as usize,
        "pending_frames":pending,"max_wait_frames":worst,"max_wait_seconds":worst as f64*f64::from(DT)})
}

fn timing(mut samples: Vec<Duration>) -> Value {
    samples.sort_unstable();
    let rank = |p: usize| samples[(p * samples.len()).div_ceil(100) - 1].as_secs_f64() * 1000.0;
    json!({"frames":samples.len(),"p50_ms":rank(50),"p99_ms":rank(99),"max_ms":rank(100),
           "above_2_1_ms":samples.iter().filter(|&&t| t>Duration::from_micros(2100)).count()})
}

fn populate(host: &ScriptHost) {
    for i in 0..220 {
        load(
            host,
            &format!("listener_{i}"),
            r#"
            calls = 0
            fablex.events.on("fixture.pulse", function(p)
                if p.active then calls = calls + 1 end
            end)
        "#,
        );
    }
    for i in 0..60 {
        let phase = (i as f64 + 0.5) / HZ as f64;
        load(
            host,
            &format!("timer_{i}"),
            &format!(
                r#"
            calls = 0
            local function beat() calls = calls + 1 end
            fablex.after({phase}, function()
                beat()
                fablex.every(1, beat)
            end)
        "#
            ),
        );
    }
    for i in 0..20 {
        load(host, &format!("tick_{i}"), TICK);
    }
}

fn group_calls(host: &ScriptHost, group: &str, size: usize, expected: Option<u64>) -> u64 {
    (0..size)
        .map(|i| {
            let id = format!("{group}_{i}");
            assert_eq!(host.mod_status(&id), Some(ModVmStatus::Active));
            let calls = probe(host, &id, "return calls").as_u64().unwrap();
            assert!(
                calls > (WARM / HZ) as u64,
                "{id} made no progress after warmup"
            );
            if let Some(n) = expected {
                assert_eq!(calls, n, "{id}");
            }
            calls
        })
        .sum()
}

fn workload(iterations: usize) {
    let host = ScriptHost::with_mock_bridge();
    assert_eq!(host.frame_settings().budget, Duration::from_millis(2));
    populate(&host);
    let payload = json!({"active":true});
    let mut samples = Vec::new();
    let mut deferred = 0;
    let mut throttled = 0;
    let mut faults = [0; 3];
    let frames = if iterations == 150_000 {
        33 * HZ
    } else {
        20 * HZ
    };
    for frame in 1..=WARM + frames {
        if frame == WARM + 1 && iterations != 0 {
            load(
                &host,
                "extra",
                &format!(
                    r#"
                calls, checksum = 0, 0
                fablex.hooks.on("tick", function()
                    local sum = checksum
                    for i = 1, {iterations} do sum = (sum + i) % 65521 end
                    checksum, calls = sum, calls + 1
                end)
            "#
                ),
            );
        }
        let start = Instant::now();
        if frame.is_multiple_of(HZ) {
            host.event_bus().emit("fixture.pulse", &payload).unwrap();
        }
        let report = host.run_frame(DT);
        let elapsed = start.elapsed();
        if frame > WARM {
            samples.push(elapsed);
        }
        deferred += report.mods_deferred;
        throttled += report.mods_throttled;
        for event in report.events {
            match event {
                FrameEvent::TickOverBudget { mod_id, .. } => {
                    assert_eq!(mod_id, "extra");
                    faults[0] += 1;
                }
                FrameEvent::ModSuspended { mod_id, .. } => {
                    assert_eq!(mod_id, "extra");
                    faults[1] += 1;
                }
                FrameEvent::ModResumed { mod_id } => {
                    assert_eq!(mod_id, "extra");
                    faults[2] += 1;
                }
                _ => {}
            }
        }
    }
    let stats = host.frame_stats();
    let total = WARM + frames;
    let pulses = group_calls(&host, "listener", 220, Some((total / HZ) as u64));
    let timers = group_calls(&host, "timer", 60, None);
    let ticks = check_ticks(&host, &stats, 20, total);
    let shared = if iterations == 0 {
        0
    } else {
        let extra = stats_for(&stats, "extra");
        if iterations == 150_000 {
            assert_eq!(faults, [9, 2, 2]);
            assert_eq!(host.mod_status("extra"), Some(ModVmStatus::Quarantined));
            assert_eq!(extra.shared_tick_calls, 9);
        } else {
            assert_eq!(host.mod_status("extra"), Some(ModVmStatus::Active));
            assert_eq!(probe(&host, "extra", "return calls"), frames);
            assert_eq!(extra.shared_tick_calls, frames as u64);
            assert_eq!(extra.shared_tick_errors, 0);
        }
        extra.shared_tick_calls
    };
    println!(
        "{}",
        json!({"workload":"delivery","vms":300+usize::from(iterations!=0),
        "hook_iterations":iterations,"warm_frames":WARM,"timing":timing(samples),
        "including_warmup":{"pulses_delivered":pulses,"timer_calls":timers,"timer_ideal":60*(total/HZ),
            "ordinary":ticks,"shared_entries":shared,"deferred":deferred,"throttled":throttled,
            "overruns":faults[0],"suspensions":faults[1],"resumes":faults[2]}})
    );
}

fn actor_burst(count: usize) {
    let bridge = Arc::new(
        MockEngineBridge::new()
            .with_all_mock_domains()
            .with_mock_actors(),
    );
    let host = ScriptHost::new(ScriptHostOptions {
        engine_bridge: bridge.clone(),
        ..Default::default()
    });
    for i in 0..3 {
        load(&host, &format!("tick_{i}"), TICK);
    }
    load(
        &host,
        "observer",
        r#"
        ids = {}
        fablex.events.on("actor.model_ready", {templates={"fixture"}}, function(ev)
            ids[#ids+1] = ev.id
        end)
    "#,
    );
    for _ in 0..HZ {
        host.run_frame(DT);
    }
    for id in 1..=count {
        bridge
            .mock_actors()
            .unwrap()
            .spawn(MockActorSpec::template("fixture").with_id(id as u64));
    }
    let mut samples = Vec::new();
    let mut events = 0;
    let mut first = None;
    let mut drained = false;
    // The queue delivers at least one event per call. Include one recovery frame.
    loop {
        assert!(samples.len() < 2048, "actor queue did not drain");
        let start = Instant::now();
        let report = host.run_frame(DT);
        let elapsed = start.elapsed();
        samples.push(elapsed);
        events += report.actor_events_delivered;
        let left = host.character_stats().events_queued;
        first.get_or_insert((elapsed, events, left));
        if drained {
            assert_eq!(left, 0);
            break;
        }
        drained = left == 0;
    }
    assert_eq!(probe(&host, "observer", "return #ids"), count);
    if count > 0 {
        assert_eq!(
            probe(&host, "observer", "return ids"),
            json!((1..=count).collect::<Vec<_>>())
        );
    }
    let (first_time, delivered, left) = first.unwrap();
    assert_eq!(delivered + left, events);
    let ticks = check_ticks(&host, &host.frame_stats(), 3, HZ + samples.len());
    println!(
        "{}",
        json!({"workload":"actors","actors":count,"warm_frames":HZ,
        "first_ms":first_time.as_secs_f64()*1000.0,"first_delivered":delivered,
        "first_remaining":left,"all_events":events,"ordered_model_ready":count,
        "drain_frames":samples.len()-1,"ordinary_including_warmup":ticks,"timing":timing(samples)})
    );
}

#[test]
#[ignore = "opt-in synthetic delivery workload"]
fn synthetic_delivery() {
    println!(); // Separate JSON lines from any test harness prefix.
    for iterations in [0, 5_000, 150_000] {
        workload(iterations);
    }
    for count in [0, 50, 500] {
        actor_burst(count);
    }
}
