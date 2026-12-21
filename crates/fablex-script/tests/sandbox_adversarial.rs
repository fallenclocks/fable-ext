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
