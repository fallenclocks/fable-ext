//! Adversarial Lua sandbox & resource-quota tests for `fablex-script`.
//!
//! Verifies that hostile or buggy scripts (infinite loops, memory exhaustion, stack overflow,
//! dangerous global probes, pathological string patterns, and coroutine yield attacks) are
//! cleanly contained or quarantined without crashing the host or disrupting sibling mods.

use fablex_script::{ModVmStatus, ScriptHost};

fn new_host() -> ScriptHost {
    ScriptHost::with_mock_bridge()
}

#[test]
fn infinite_loop_is_quarantined_while_sibling_mod_keeps_running() {
    let host = new_host();
    host.load_inline_mod(
        "healthy_mod",
        "healthy.lua",
        r#"
        ticks = 0
        function on_tick(dt)
            ticks = ticks + 1
        end
        "#,
        None,
        None,
    )
    .unwrap();

    // Infinite loop during load or tick must be trapped by instruction quota (FX-E402).
    let res = host.load_inline_mod("spin_on_load", "spin.lua", "while true do end", None, None);
    assert!(res.is_err(), "infinite loop during load must fail");

    host.load_inline_mod(
        "spin_on_tick",
        "spin_tick.lua",
        r#"
        function on_tick(dt)
            while true do end
        end
        "#,
        None,
        None,
    )
    .unwrap();

    for _ in 0..5 {
        let _ = host.run_frame(1.0 / 60.0);
    }

    assert_ne!(
        host.mod_status("spin_on_tick"),
        Some(ModVmStatus::Active),
        "spinning mod must be quarantined"
    );
    assert_eq!(host.mod_status("healthy_mod"), Some(ModVmStatus::Active));
    let ticks = host
        .eval_json_in_mod("healthy_mod", "check", "return ticks")
        .unwrap();
    assert_eq!(ticks.as_u64(), Some(5));
}

#[test]
fn memory_bomb_and_stack_overflow_are_contained() {
    let host = new_host();

    // Memory allocation bomb: must hit the per-VM memory cap without aborting.
    let mem_res = host.load_inline_mod(
        "mem_bomb",
        "mem.lua",
        r#"
        local t = {}
        local chunk = string.rep("A", 4096)
        for i = 1, 20000 do
            t[i] = chunk .. tostring(i)
        end
        "#,
        None,
        None,
    );
    assert!(mem_res.is_err(), "memory bomb must be rejected by VM quota");

    // Unbounded recursion (stack overflow)
    let rec_res = host.load_inline_mod(
        "stack_bomb",
        "stack.lua",
        r#"
        local function recurse(n) return recurse(n + 1) + 1 end
        recurse(0)
        "#,
        None,
        None,
    );
    assert!(rec_res.is_err(), "infinite recursion must fail cleanly");
}

#[test]
fn sandbox_blocks_os_io_debug_loader_escapes_and_pathological_patterns() {
    let host = new_host();
    host.load_inline_mod(
        "probe_mod",
        "probe.lua",
        r#"
        blocked = {
            os = (os == nil),
            io = (io == nil),
            debug = (debug == nil),
            dofile = (dofile == nil),
            loadfile = (loadfile == nil),
            package_loadlib = (package == nil or package.loadlib == nil),
            package_searchpath = (package == nil or package.searchpath == nil),
            package_cpath_empty = (package == nil or package.cpath == ""),
            require_escape_blocked = (not pcall(function() require("../../etc/passwd") end)),
        }
        "#,
        None,
        None,
    )
    .unwrap();

    let blocked = host
        .eval_json_in_mod("probe_mod", "check_globals", "return blocked")
        .unwrap();
    for key in [
        "os",
        "io",
        "debug",
        "dofile",
        "loadfile",
        "package_loadlib",
        "package_searchpath",
        "package_cpath_empty",
        "require_escape_blocked",
    ] {
        assert_eq!(
            blocked[key].as_bool(),
            Some(true),
            "sandbox invariant '{key}' must hold"
        );
    }

    // Catastrophic backtracking pattern / huge string.rep must be rejected by string guard or quota.
    let pat_res = host.load_inline_mod(
        "pattern_bomb",
        "pat.lua",
        r#"
        local s = string.rep("a", 50000)
        string.find(s, "a*a*a*a*a*a*a*a*b")
        "#,
        None,
        None,
    );
    assert!(
        pat_res.is_err(),
        "pathological Lua pattern backtracking must be blocked"
    );

    let rep_res = host.load_inline_mod(
        "rep_bomb",
        "rep.lua",
        r#"local _ = string.rep("abcdefgh", 100000000)"#,
        None,
        None,
    );
    assert!(rep_res.is_err(), "oversized string.rep must be blocked");
}

/// Runs `body` in the first frame of a mod next to a healthy one, and returns what the mod's
/// `result` holds afterwards. The point is that it returns at all.
fn result_of_one_frame(body: &str) -> serde_json::Value {
    let host = new_host();
    // On a busy machine the default frame budget can run out and push the healthy mod to the
    // next frame. This is about calls that never return, so give the frame room.
    host.set_frame_settings(fablex_script::FrameSettings {
        budget: std::time::Duration::from_secs(10),
        ..host.frame_settings()
    });
    let healthy = "ticks = 0 function on_tick() ticks = ticks + 1 end";
    host.load_inline_mod("healthy_mod", "healthy.lua", healthy, None, None)
        .unwrap();
    let script = format!(
        "result = 'cut off'\nfunction on_tick()\nfunction on_tick() end\nresult = (function() {body} end)()\nend"
    );
    host.load_inline_mod("hostile", "hostile.lua", &script, None, None)
        .unwrap();
    let started = std::time::Instant::now();
    for _ in 0..3 {
        let _ = host.run_frame(1.0 / 60.0);
    }
    assert!(started.elapsed().as_secs() < 20, "{body}");
    let ticks = host.eval_json_in_mod("healthy_mod", "check", "return ticks");
    assert_eq!(ticks.unwrap().as_u64(), Some(3), "{body}");
    host.eval_json_in_mod("hostile", "check", "return result")
        .unwrap_or_default()
}

#[test]
fn library_calls_that_never_return_are_cut_off() {
    let huge = "local t = setmetatable({}, {__len = function() return 1 << 40 end})";
    for call in [
        "table.move({1}, 1, 1 << 40, 2)",
        "table.move({1}, '1', '1e12', 2)",
        "table.insert(t, 1, 'x')",
        "table.insert(t, '1', 'x')",
        "table.remove(t, 1)",
        "table.remove(t, '1')",
        "for i = 1, 1e6 do table.insert(big, 1, i) end",
        "for i = 1, 1e6 do collectgarbage() end",
        "xpcall(error, function() while true do end end)",
        "xpcall(function() while true do end end, function() while true do end end)",
    ] {
        let body = format!(
            "{huge} local big = {{}} for i = 1, 5000 do big[i] = {{}} end {call} return 'done'"
        );
        let result = result_of_one_frame(&body);
        assert!(result.is_null() || result == "cut off", "{call}: {result}");
    }
    assert_eq!(
        result_of_one_frame("return ('').rep('', 1 << 40) .. string.rep('', '1e12', '')"),
        ""
    );
    let finalizer = result_of_one_frame(
        "return select(2, pcall(setmetatable, {}, {__gc = function() while true do end end}))",
    );
    assert!(finalizer.as_str().unwrap().contains("__gc"), "{finalizer}");
}

#[test]
fn xpcall_handlers_still_see_the_error() {
    assert_eq!(
        result_of_one_frame(
            "local ok, a, b = xpcall(function(x) error({code = x}, 0) end, function(e) return e.code + 1, 'dropped' end, 6)
            return tostring(ok) .. a .. tostring(b)"
        ),
        "false7nil"
    );
    assert_eq!(
        result_of_one_frame("return select(2, pcall(xpcall, print, nil)) ~= nil"),
        true
    );
}

/// Lua code counts one call as one instruction, so only the time limit stops this.
#[test]
fn slow_library_calls_run_out_of_time() {
    let host = ScriptHost::with_mock_bridge();
    host.load_inline_mod(
        "slow",
        "init.lua",
        "local s = string.rep('a', 4e6)
        function on_tick() for i = 1, 30000 do local r = #s:lower() end end",
        None,
        None,
    )
    .unwrap();
    host.load_inline_mod(
        "good",
        "init.lua",
        "ticks = 0 function on_tick() ticks = ticks + 1 end",
        None,
        None,
    )
    .unwrap();
    let started = std::time::Instant::now();
    let _ = host.run_frame(1.0 / 60.0);
    // Stopping takes until the next look at the clock, which a loaded test machine can delay.
    assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
    let logs = host.logs();
    assert!(
        logs.iter()
            .any(|l| l.message.contains("max_run_ms (2000 ms")),
        "{logs:?}"
    );
    let _ = host.run_frame(1.0 / 60.0);
    let ticks = host
        .eval_json_in_mod("good", "check", "return ticks")
        .unwrap();
    assert!(ticks.as_u64().unwrap() >= 1);

    // A script that is slow while it loads says which limit it hit.
    let limits = fablex_scene::LuaLimits {
        max_run_ms: Some(50),
        ..Default::default()
    };
    let slow_load = "local s = string.rep('a', 4e6) for i = 1, 30000 do local r = #s:lower() end";
    let refused = host
        .load_inline_mod("slow_load", "init.lua", slow_load, Some(limits), None)
        .unwrap_err();
    assert!(refused.to_string().contains("time limit"), "{refused}");
}

#[test]
fn payloads_that_grow_in_conversion_are_refused() {
    // 32 tables in Lua, four billion values when written out.
    let shared = "local t = {1} for i = 1, 30 do t = {t, t} end
        local out = table.pack(pcall(fablex.events.emit, 'x.y', t))
        return tostring(out[1]) .. tostring(out[2]) .. tostring(out[3])";
    let refused = result_of_one_frame(shared);
    assert!(refused.to_string().contains("64 MiB"), "{refused}");

    // Each level has a list part and a named field, which took twice as long as the one below.
    let nested = "local t = {name = 'leaf'} for i = 1, 28 do t = {t, name = 'n'} end
        return fablex.events.emit('x.y', t)";
    assert_eq!(result_of_one_frame(nested), 0);
}

#[test]
fn a_mod_that_keeps_subscribing_is_told_so() {
    for subscribe in [
        "fablex.events.on('some.topic.' .. i, print)",
        "fablex.hooks.on('asset_resolve', print)",
    ] {
        let body = format!(
            "for i = 1, 10000 do local ok, e = pcall(function() {subscribe} end)
             if not ok then return i .. ': ' .. tostring(e) end end"
        );
        let result = result_of_one_frame(&body);
        assert!(
            result.as_str().unwrap().contains("4097: ") && result.to_string().contains("off()"),
            "{subscribe}: {result}"
        );
    }
}
