//! Integration tests for supervisor Wave 2 extensions:
//! - `F-44`: refused calls (`InvalidCall`) inside pure pipeline phases, undeclared overrides,
//!   and non-finite operands suspend the offending mod while leaving seam values unaffected.
//! - `F-45`: `lua_limits.max_run_ms` wall-clock run limit reports `Fault::SlowRun` and
//!   callbacks outside frame mode are timed.

use std::sync::Arc;
use std::time::Duration;

use fablex_bridge_api::{HookContext, HookPoint, HookValue};
use fablex_scene::LuaLimits;
use fablex_script::{
    Fault, FrameEvent, ModVmStatus, ProviderKind, ScriptHost, SupervisorPolicy,
};

fn price_context() -> HookContext {
    let mut ctx = HookContext::new(HookPoint::PriceCalc);
    ctx.data
        .insert("is_buying".to_owned(), HookValue::Bool(true));
    ctx.data.insert("base_price".to_owned(), HookValue::Int(50));
    ctx
}

#[test]
fn f44_actuator_in_pure_add_handler_suspends_mod_and_leaves_price_unaffected() {
    let host = ScriptHost::with_mock_bridge();
    host.set_supervisor_policy(SupervisorPolicy {
        window_frames: 600,
        strikes_to_suspend: 3,
        suspend_frames: 10,
        max_suspensions: 2,
        forgive_frames: 36_000,
    });
    host.load_inline_mod(
        "bad_actor",
        "main.lua",
        r#"
        local p = fablex.pipeline("economy.price")
        p:add(function(ev)
            fablex.player.set_health(999)
            return 25
        end)
        "#,
        None,
        None,
    )
    .unwrap();

    let ctx = price_context();
    for frame in 1..=3 {
        let out = host.evaluate_pipeline("economy.price", 50.0, &ctx);
        assert_eq!(out.value, 50.0, "frame {frame}: price must stay unaffected");
        let rep = host.run_frame(1.0 / 60.0);
        if frame < 3 {
            assert_eq!(host.mod_status("bad_actor"), Some(ModVmStatus::Active));
        } else {
            assert_eq!(host.mod_status("bad_actor"), Some(ModVmStatus::Suspended));
            assert!(
                rep.events.iter().any(|ev| matches!(
                    ev,
                    FrameEvent::ModSuspended {
                        mod_id,
                        cause: Fault::InvalidCall,
                        ..
                    } if mod_id == "bad_actor"
                )),
                "expected ModSuspended(InvalidCall), got {:?}",
                rep.events
            );
        }
    }

    // While suspended, price remains unaffected and handler is skipped.
    let out = host.evaluate_pipeline("economy.price", 50.0, &ctx);
    assert_eq!(out.value, 50.0);
}

#[test]
fn f44_undeclared_override_and_nan_operand_count_as_invalid_call() {
    let host = ScriptHost::with_mock_bridge();
    host.set_supervisor_policy(SupervisorPolicy {
        window_frames: 600,
        strikes_to_suspend: 3,
        suspend_frames: 10,
        max_suspensions: 2,
        forgive_frames: 36_000,
    });
    host.load_inline_mod(
        "bad_ops",
        "main.lua",
        r#"
        local p = fablex.pipeline("economy.price")
        -- 1st InvalidCall: undeclared strong override
        pcall(function() p:override(function() return 10 end) end)
        -- 2nd InvalidCall: non-finite constant
        pcall(function() p:constant("add", 0/0) end)
        -- 3rd InvalidCall: handler returns NaN when evaluated
        p:add(function() return 0/0 end)
        "#,
        None,
        None,
    )
    .unwrap();

    assert_eq!(host.mod_status("bad_ops"), Some(ModVmStatus::Active));
    let out = host.evaluate_pipeline("economy.price", 40.0, &price_context());
    assert_eq!(out.value, 40.0);
    assert_eq!(host.mod_status("bad_ops"), Some(ModVmStatus::Suspended));
}

#[test]
fn f45_host_call_sleeping_past_max_run_ms_reports_slow_run_and_times_non_frame_callbacks() {
    let host = ScriptHost::with_mock_bridge();
    host.set_supervisor_policy(SupervisorPolicy {
        window_frames: 600,
        strikes_to_suspend: 1,
        suspend_frames: 10,
        max_suspensions: 2,
        forgive_frames: 36_000,
    });

    // Provider registers a Rust host handler that sleeps 30ms inside a host call,
    // while the caller mod sets `lua_limits.max_run_ms = 10`.
    host.interop()
        .provide(
            "sleeper",
            "util",
            "1.0.0",
            ProviderKind::Native,
            vec!["nap".to_owned()],
            Arc::new(|method, _args| {
                if method == "nap" {
                    std::thread::sleep(Duration::from_millis(30));
                    Ok(serde_json::json!(true))
                } else {
                    Err(fablex_script::InteropError::Invalid("unknown".to_owned()))
                }
            }),
            0,
        )
        .unwrap();

    let limits = LuaLimits {
        max_run_ms: Some(10),
        ..LuaLimits::default()
    };
    host.load_inline_mod(
        "slow_cb",
        "main.lua",
        r#"
        fablex.events.on("test:trigger", function()
            local api = fablex.interop.get("sleeper/util")
            api.nap({})
        end)
        "#,
        Some(limits),
        None,
    )
    .unwrap();

    // Emit OUTSIDE frame mode — non-frame callback timing must be measured AND trigger SlowRun.
    host.event_bus()
        .emit("test:trigger", &serde_json::json!({}))
        .unwrap();

    assert_eq!(host.mod_status("slow_cb"), Some(ModVmStatus::Suspended));
    let stats = host.frame_stats();
    let slow_stats = stats
        .iter()
        .find(|s| s.mod_id == "slow_cb")
        .expect("non-frame callback must be recorded in frame_stats");
    assert!(
        slow_stats.runs >= 1 && slow_stats.peak >= Duration::from_millis(10),
        "expected recorded non-frame duration >= 10ms, got {slow_stats:?}"
    );

    let rep = host.run_frame(1.0 / 60.0);
    assert!(
        rep.events.iter().any(|ev| matches!(
            ev,
            FrameEvent::ModSuspended {
                mod_id,
                cause: Fault::SlowRun,
                ..
            } if mod_id == "slow_cb"
        )),
        "expected ModSuspended(SlowRun), got {:?}",
        rep.events
    );
}
