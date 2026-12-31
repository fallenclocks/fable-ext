//! A mod whose Lua runs out of memory is quarantined at once, as its `FX-E402` says.
//!
//! Here Lua's own allocator refuses the memory. The host's checks do not see that one coming.

use fablex_scene::{ErrorCode, LuaLimits};
use fablex_script::{FrameSettings, ScriptHost};
use serde_json::json;
use std::time::Duration;

/// Keeps 40 MB. The default limit is 16 MB.
const KEEP_40_MB: &str = "kept = {} \
     for i = 1, 40 do kept[i] = ('x'):rep(1024 * 1024) .. i end";

fn assert_quarantined_in_one_frame(what: &str, source: &str, limits: Option<LuaLimits>) {
    let host = ScriptHost::with_mock_bridge();
    // No shared time limit (zero): on a busy computer the first mod can use up the 2 ms, and
    // the second one then runs a frame later.
    host.set_frame_settings(FrameSettings {
        budget: Duration::ZERO,
        ..FrameSettings::default()
    });
    host.load_inline_mod("healthy", "scripts/main.lua", COUNT_TICKS, None, None)
        .unwrap();
    host.load_inline_mod("memhog", "scripts/main.lua", source, limits, None)
        .unwrap_or_else(|d| panic!("{what}: {d:?}"));

    host.run_frame(0.016);
    host.event_bus().emit("ping", &json!({})).unwrap();

    let diagnostics = host.take_diagnostics();
    assert!(
        host.is_quarantined("memhog"),
        "{what}: {diagnostics:?} {:?}",
        host.logs()
    );
    assert_eq!(diagnostics.len(), 1, "{what}: {diagnostics:?}");
    assert_eq!(diagnostics[0].code, ErrorCode::FxE402, "{what}");
    assert!(diagnostics[0].what.contains("memory limit"), "{what}");

    host.run_frame(0.016);
    assert!(!host.is_quarantined("healthy"), "{what}");
    assert_eq!(
        host.eval_json_in_mod("healthy", "check", "return ticks")
            .unwrap(),
        json!(2),
        "{what}"
    );
}

const COUNT_TICKS: &str = "ticks = 0 function on_tick() ticks = ticks + 1 end";

#[test]
fn running_out_of_memory_quarantines_at_once() {
    for (what, source) in [
        ("on_tick", format!("function on_tick() {KEEP_40_MB} end")),
        (
            "event handler",
            format!("fablex.events.on('ping', function() {KEEP_40_MB} end)"),
        ),
        (
            "timer",
            format!("fablex.after(0, function() {KEEP_40_MB} end)"),
        ),
        ("task", format!("fablex.task(function() {KEEP_40_MB} end)")),
        (
            "coroutine.wrap",
            format!("function on_tick() coroutine.wrap(function() {KEEP_40_MB} end)() end"),
        ),
        (
            "pcall that raises the error again",
            format!(
                "function on_tick() \
                     local ok, e = pcall(function() {KEEP_40_MB} end) \
                     if not ok then error(e, 0) end \
                 end"
            ),
        ),
    ] {
        assert_quarantined_in_one_frame(what, &source, None);
    }
}

/// `string.gsub` is a host function, so the error arrives wrapped in another one.
#[test]
fn running_out_of_memory_inside_a_host_function_quarantines_at_once() {
    assert_quarantined_in_one_frame(
        "string.gsub",
        "local text = ('x'):rep(500000) \
         function on_tick() \
             kept = {} \
             for i = 1, 40 do kept[i] = text:gsub('^x', 'y') end \
         end",
        None,
    );
}

/// The call is over `max_run_ms` as well, which alone is only a strike.
#[test]
fn out_of_memory_counts_before_a_slow_run() {
    let limits = LuaLimits {
        max_run_ms: Some(1),
        ..LuaLimits::default()
    };
    assert_quarantined_in_one_frame(
        "slow and out of memory",
        &format!("function on_tick() {KEEP_40_MB} end"),
        Some(limits),
    );
}

/// The mod that asked did nothing wrong, so only the one that answers is quarantined.
#[test]
fn a_contract_handler_out_of_memory_quarantines_its_own_mod() {
    let host = ScriptHost::with_mock_bridge();
    let provider = format!(
        "fablex.contracts.provide('memhog:big', 'first', function() {KEEP_40_MB} return 1 end)"
    );
    host.load_inline_mod("memhog", "scripts/main.lua", &provider, None, None)
        .unwrap();
    host.load_inline_mod(
        "asker",
        "scripts/main.lua",
        "function on_tick() asked = true answer = fablex.contracts.ask('memhog:big') end",
        None,
        None,
    )
    .unwrap();

    host.run_frame(0.016);

    let diagnostics = host.take_diagnostics();
    assert!(host.is_quarantined("memhog"), "{:?}", host.logs());
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0].code, ErrorCode::FxE402);
    assert!(!host.is_quarantined("asker"));
    assert_eq!(
        host.eval_json_in_mod("asker", "check", "return asked and answer == nil")
            .unwrap(),
        json!(true)
    );
}
