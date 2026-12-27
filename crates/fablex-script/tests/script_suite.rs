//! Comprehensive test suite for `fablex-script`: Lua 5.4 sandboxing, quotas (`FX-E402`),
//! per-mod syntax/runtime quarantine (`FX-E401`), cross-VM event bus, config/cosave/hooks,
//! all 6 RPG domains + degraded nil domains, atomic `reload_mod`, and boot rollback.

use std::sync::{Arc, Mutex};

use fablex_abi::{FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR};
use fablex_bridge_api::{
    CombatDamageEvent, DamageKind, DomainId, EngineBridge, EntityHandle, HookContext, HookPoint,
    HookValue, MenuEvent, MenuEventKind, MockEngineBridge, ModSide, PriceCalcEvent,
};
use fablex_scene::{ErrorCode, LuaLimits, ModManifest, ResolvedMod, TransactionLog};
use fablex_script::{
    check_lua_syntax, check_mod_scripts, ModVmStatus, ScriptHost, ScriptHostOptions,
    MAX_EVENT_DISPATCH_DEPTH,
};
use fablex_sdk::CoSaveStore;
use serde_json::json;
use tempfile::TempDir;

#[test]
fn syntax_checking_accepts_empty_comments_and_attributes_broken_file_with_line() {
    assert!(check_lua_syntax("", "scripts/empty.lua", "mod_ok").is_ok());
    assert!(check_lua_syntax("-- just comments\n-- another\n", "scripts/c.lua", "mod_ok").is_ok());

    let err = check_lua_syntax(
        "local x = 1\nlocal y = ???\n",
        "scripts/broken.lua",
        "bad_mod",
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::FxE401);
    assert_eq!(err.mods, vec!["bad_mod"]);
    assert_eq!(err.location.as_deref(), Some("scripts/broken.lua"));
    assert!(
        err.what.contains("broken.lua") && (err.what.contains("line 2") || err.why.contains(":2:")),
        "expected broken.lua & line hint in what='{}' why='{}'",
        err.what,
        err.why
    );

    // Check mod directory helper catches scripts errors cleanly
    let tmp = TempDir::new().unwrap();
    let scripts = tmp.path().join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    std::fs::write(scripts.join("main.lua"), "local ok = 42\n").unwrap();
    std::fs::write(scripts.join("broken.lua"), "function oops(\n").unwrap();

    let mf = ModManifest::from_json_value(
        json!({
            "schema_version": 1,
            "mod_id": "bad_dir_mod",
            "name": "Bad",
            "version": "1.0.0",
            "abi_version": format!("{FABLEX_ABI_MAJOR}.{FABLEX_ABI_MINOR}"),
            "tiers": { "scripts": ["scripts/main.lua"] }
        }),
        None,
        None,
    )
    .unwrap();
    let diags = check_mod_scripts("bad_dir_mod", tmp.path(), &mf);
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].code, ErrorCode::FxE401);
    assert_eq!(diags[0].mods, vec!["bad_dir_mod"]);
    assert_eq!(diags[0].location.as_deref(), Some("scripts/broken.lua"));
}

#[test]
fn sandbox_strips_dangerous_globals_blocks_bytecode_and_confines_require() {
    let tmp = TempDir::new().unwrap();
    let mod_dir = tmp.path().join("sandbox_mod");
    let outside = tmp.path().join("secret.lua");
    std::fs::create_dir_all(mod_dir.join("scripts/sub")).unwrap();
    std::fs::write(&outside, "return 'LEAKED'").unwrap();
    std::fs::write(
        mod_dir.join("scripts/sub/helper.lua"),
        "return { answer = 42 }",
    )
    .unwrap();

    let host = ScriptHost::with_mock_bridge();
    host.load_inline_mod(
        "sandbox_mod",
        "scripts/main.lua",
        r#"
            assert(io == nil, "io must be stripped")
            assert(os == nil, "os must be stripped")
            assert(debug == nil, "debug must be stripped")
            assert(dofile == nil, "dofile must be stripped")
            assert(loadfile == nil, "loadfile must be stripped")
            assert(package.loadlib == nil, "package.loadlib must be stripped")

            -- Binary bytecode load must fail
            local ok_b, _ = pcall(load, "\27Lua\84", "evil", "b")
            assert(not ok_b, "bytecode loading must be rejected")

            -- Safe inside-mod require succeeds
            local h = require("sub.helper")
            assert(h.answer == 42, "in-mod require failed")

            -- Traversal outside scripts/ fails
            local ok_trav, _ = pcall(require, "../secret")
            assert(not ok_trav, "parent directory traversal must be blocked")

            -- Absolute/drive path fails
            local ok_abs, _ = pcall(require, "/etc/passwd")
            assert(not ok_abs, "absolute require path must be blocked")
            return true
        "#,
        None,
        Some(&mod_dir),
    )
    .expect("sandbox assertions should pass");
}

#[test]
fn quotas_quarantine_infinite_loops_oom_and_pcall_or_coroutine_escapes() {
    // 1. Instruction quota catches runaway loop + pcall cannot trap FX-E402
    let host = ScriptHost::with_mock_bridge();
    let limits = LuaLimits {
        max_memory_bytes: 512 * 1024,
        max_instructions_per_call: 2_000,
        ..LuaLimits::default()
    };

    host.load_inline_mod(
        "healthy_mod",
        "scripts/main.lua",
        "counter = 0\nfablex.hooks.on('tick', function() counter = counter + 1 end)",
        Some(limits),
        None,
    )
    .unwrap();

    let err_loop = host
        .load_inline_mod(
            "loop_mod",
            "scripts/loop.lua",
            r#"
                for i = 1, 10 do
                    pcall(function()
                        while true do end
                    end)
                end
            "#,
            Some(limits),
            None,
        )
        .unwrap_err();
    assert_eq!(err_loop.code, ErrorCode::FxE402);
    assert_eq!(err_loop.mods, vec!["loop_mod"]);
    assert!(host.is_quarantined("loop_mod"));
    assert!(!host.is_quarantined("healthy_mod"));

    // 2. Coroutine infinite loop is also terminated by FX-E402
    let err_co = host
        .load_inline_mod(
            "co_loop_mod",
            "scripts/co.lua",
            r#"
                local co = coroutine.create(function()
                    while true do end
                end)
                coroutine.resume(co)
            "#,
            Some(limits),
            None,
        )
        .unwrap_err();
    assert_eq!(err_co.code, ErrorCode::FxE402);
    assert!(host.is_quarantined("co_loop_mod"));

    // 3. Memory quota catches OOM allocation bloat with FX-E402
    let mem_limits = LuaLimits {
        max_memory_bytes: 128 * 1024,
        max_instructions_per_call: 500_000,
        ..LuaLimits::default()
    };
    let err_oom = host
        .load_inline_mod(
            "oom_mod",
            "scripts/oom.lua",
            r#"
                local t = {}
                for i = 1, 1000 do
                    t[i] = string.rep("A", 4096)
                end
            "#,
            Some(mem_limits),
            None,
        )
        .unwrap_err();
    assert_eq!(err_oom.code, ErrorCode::FxE402);
    assert_eq!(err_oom.mods, vec!["oom_mod"]);
    assert!(host.is_quarantined("oom_mod"));

    // Healthy mod STILL keeps executing hooks cleanly!
    let mut ctx = HookContext::tick(0.016);
    host.dispatch_hook(&HookPoint::Tick, &mut ctx);
    assert_eq!(
        host.eval_json_in_mod("healthy_mod", "check", "return counter")
            .unwrap(),
        json!(1)
    );
}

#[test]
fn runtime_error_quarantines_only_offending_mod_and_detaches_callbacks() {
    let host = ScriptHost::with_mock_bridge();
    host.load_inline_mod(
        "good_mod",
        "scripts/main.lua",
        r#"
            seen = 0
            fablex.events.on("ping", function(p) seen = seen + p.val end)
            fablex.hooks.on("tick", function(ctx) ctx.data.good = true end)
        "#,
        None,
        None,
    )
    .unwrap();
    host.load_inline_mod(
        "flaky_mod",
        "scripts/flaky.lua",
        r#"
            fablex.events.on("ping", function(_)
                error("kaboom inside event")
            end)
            fablex.hooks.on("tick", function(_)
                error("should never run twice")
            end)
        "#,
        None,
        None,
    )
    .unwrap();

    // Configure a tight supervisor policy (no suspensions, 3 strikes -> quarantine) to verify
    // single-strike survival and multi-strike quarantine isolation.
    host.set_supervisor_policy(fablex_script::SupervisorPolicy {
        window_frames: 600,
        strikes_to_suspend: 3,
        suspend_frames: 600,
        max_suspensions: 0,
        forgive_frames: 36_000,
    });

    // First ping triggers flaky_mod error -> 1 strike does NOT quarantine flaky_mod; good_mod
    // STILL receives ping!
    host.exec_in_mod(
        "good_mod",
        "emit",
        r#"fablex.events.emit("ping", { val = 5 })"#,
    )
    .unwrap();
    assert!(!host.is_quarantined("flaky_mod"));
    assert_eq!(host.mod_status("good_mod"), Some(ModVmStatus::Active));
    assert_eq!(
        host.eval_json_in_mod("good_mod", "check", "return seen")
            .unwrap(),
        json!(5)
    );

    // Two more faults inside the window quarantine ONLY flaky_mod and detach its callbacks.
    host.exec_in_mod(
        "good_mod",
        "emit2",
        r#"fablex.events.emit("ping", { val = 0 }); fablex.events.emit("ping", { val = 0 })"#,
    )
    .unwrap();
    assert!(host.is_quarantined("flaky_mod"));
    assert_eq!(host.mod_status("good_mod"), Some(ModVmStatus::Active));

    // Flaky mod's multiplexer callbacks and events were completely detached!
    let mut ctx = HookContext::tick(0.016);
    host.dispatch_hook(&HookPoint::Tick, &mut ctx);
    assert_eq!(ctx.data.get("good"), Some(&HookValue::Bool(true)));
    assert_eq!(host.multiplexer().count_for(&HookPoint::Tick), 1);

    let diags = host.diagnostics();
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].code, ErrorCode::FxE401);
    assert_eq!(diags[0].mods, vec!["flaky_mod"]);
    assert!(
        diags[0].what.contains("kaboom inside event") && diags[0].why.contains("flaky.lua"),
        "expected the cause in '{}' and the traceback in '{}'",
        diags[0].what,
        diags[0].why
    );
}

#[test]
fn cross_vm_event_bus_isolates_values_and_caps_recursion_at_16() {
    let host = ScriptHost::with_mock_bridge();
    host.load_inline_mod(
        "sender_mod",
        "scripts/sender.lua",
        r#"
            local ok_fn = pcall(function() fablex.events.emit("bad", { fn = function() end }) end)
            assert(not ok_fn, "functions must not cross VM boundary")
        "#,
        None,
        None,
    )
    .unwrap();

    host.load_inline_mod(
        "receiver_mod",
        "scripts/receiver.lua",
        r#"
            received = {}
            fablex.events.on("chat", function(payload)
                -- Mutating received table stays local to receiver_mod VM
                payload.mutated_locally = true
                table.insert(received, payload.msg)
            end)

            depth_seen = 0
            fablex.events.on("recurse", function(n)
                depth_seen = n
                fablex.events.emit("recurse", n + 1)
            end)
        "#,
        None,
        None,
    )
    .unwrap();

    host.exec_in_mod(
        "sender_mod",
        "send_chat",
        r#"
            local t = { msg = "hello" }
            local delivered = fablex.events.emit("chat", t)
            assert(delivered == 1)
            assert(t.mutated_locally == nil, "sender table must stay isolated")
        "#,
    )
    .unwrap();
    assert_eq!(
        host.eval_json_in_mod("receiver_mod", "chk", "return received")
            .unwrap(),
        json!(["hello"])
    );

    // Recursion cap MAX_EVENT_DISPATCH_DEPTH == 16 triggers cleanly without stack overflow.
    // Under supervision, repeated recursion errors quarantine receiver_mod while leaving
    // sender_mod intact!
    host.set_supervisor_policy(fablex_script::SupervisorPolicy {
        window_frames: 600,
        strikes_to_suspend: 3,
        suspend_frames: 600,
        max_suspensions: 0,
        forgive_frames: 36_000,
    });
    for _ in 0..3 {
        let _ = host
            .exec_in_mod(
                "sender_mod",
                "boom_recurse",
                r#"fablex.events.emit("recurse", 1)"#,
            )
            .unwrap();
    }
    assert!(!host.is_quarantined("sender_mod"));
    assert!(host.is_quarantined("receiver_mod"));
    let diags = host.diagnostics();
    assert!(
        diags.iter().any(|d| d.code == ErrorCode::FxE401
            && d.mods == vec!["receiver_mod"]
            && (d.what.contains("recursion depth") || d.why.contains("recursion depth"))
            && (d.what.contains(&MAX_EVENT_DISPATCH_DEPTH.to_string())
                || d.why.contains(&MAX_EVENT_DISPATCH_DEPTH.to_string()))),
        "expected FX-E401 recursion depth diagnostic in {diags:?}"
    );
}

#[test]
fn lua_combined_budget_reports_both_refusals_and_preserves_data() {
    let host = ScriptHost::with_mock_bridge();
    host.cosave().lock().unwrap().set_mod_total_limit(12);
    host.load_inline_mod(
        "mod_a",
        "scripts/main.lua",
        r#"
        local c = fablex.cosave
        local a = c.actor(77)
        c.set("x", 1)
        a.set("y", 123)
        for _, write in ipairs({
            function() c.set("x", 12) end,
            function() a.set("y", 1234) end
        }) do
            local ok, why = pcall(write)
            assert(not ok and string.find(tostring(why), "mod_total_limit_mib", 1, true))
        end
        assert(c.get("x") == 1 and a.get("y") == 123)
    "#,
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        host.logs()
            .iter()
            .filter(|l| l.message.contains("FX-W420"))
            .count(),
        2
    );
}

#[test]
fn config_cosave_log_and_mod_metadata_are_isolated_and_persisted() {
    let tmp = TempDir::new().unwrap();
    let mod_a_dir = tmp.path().join("mods/mod_a");
    let mod_b_dir = tmp.path().join("mods/mod_b");
    let cfg_override_dir = tmp.path().join("mods/_config");
    std::fs::create_dir_all(&mod_a_dir).unwrap();
    std::fs::create_dir_all(&mod_b_dir).unwrap();
    std::fs::create_dir_all(&cfg_override_dir).unwrap();

    std::fs::write(
        mod_a_dir.join("config.defaults.toml"),
        "damage_scale = 1.5\nenabled = true\n",
    )
    .unwrap();

    let cosave = Arc::new(Mutex::new(CoSaveStore::new()));
    let host = ScriptHost::new(ScriptHostOptions {
        cosave: Arc::clone(&cosave),
        config_override_dir: Some(cfg_override_dir.clone()),
        ..Default::default()
    });

    host.load_inline_mod(
        "mod_a",
        "scripts/main.lua",
        r#"
            fablex.log.info("mod_a booting")
            assert(fablex.mod.id == "mod_a")
            assert(fablex.config.get("damage_scale") == 1.5)
            fablex.config.set("damage_scale", 2.25)
            assert(fablex.config.reload())
            assert(fablex.config.get("damage_scale") == 2.25)

            fablex.cosave.set("kills", { count = 7 })
            assert(fablex.cosave.get("kills").count == 7)
        "#,
        None,
        Some(&mod_a_dir),
    )
    .unwrap();

    host.load_inline_mod(
        "mod_b",
        "scripts/main.lua",
        r#"
            -- mod_b must NOT see mod_a's co-save or config keys
            assert(fablex.cosave.get("kills") == nil)
            fablex.cosave.set("kills", { count = 99 })
            assert(fablex.cosave.delete("kills") == true)
            assert(fablex.cosave.delete("kills") == false)
            assert(#fablex.cosave.list_keys() == 0)
            assert(fablex.mod.is_mod_loaded("mod_a"))
        "#,
        None,
        Some(&mod_b_dir),
    )
    .unwrap();

    assert!(cfg_override_dir.join("mod_a.toml").is_file());
    assert!(host
        .logs()
        .iter()
        .any(|l| l.mod_id == "mod_a" && l.message == "mod_a booting"));
    let g = cosave.lock().unwrap();
    assert_eq!(
        g.scoped("mod_a")
            .unwrap()
            .get_json::<serde_json::Value>("kills")
            .unwrap(),
        Some(json!({"count": 7}))
    );
}

#[test]
fn six_domains_and_degraded_nil_domain_isolation() {
    // 1. All 6 domains enabled via MockEngineBridge
    let bridge = Arc::new(MockEngineBridge::new().with_all_mock_domains());
    let host = ScriptHost::new(ScriptHostOptions {
        engine_bridge: Arc::clone(&bridge) as Arc<dyn EngineBridge>,
        ..Default::default()
    });

    host.load_inline_mod(
        "domain_mod",
        "scripts/main.lua",
        r#"
            -- Character
            fablex.domains.character.set_slot_mesh(1, "weapon", "data/models/axe.modelbin")
            assert(fablex.domains.character.get_slot_mesh(1, "weapon") == "data/models/axe.modelbin")
            fablex.domains.character.register_wardrobe_item({
                namespaced_id = "domain_mod:coat",
                slot = "torso",
                model_vpath = "data/models/coat.modelbin"
            })
            assert(#fablex.domains.character.list_wardrobe() == 1)

            -- UI
            assert(fablex.domains.ui.is_overlay_enabled() == true)
            fablex.domains.ui.set_input_capture({ keyboard = true, mouse = false, gamepad = true })
            assert(fablex.domains.ui.get_input_capture().keyboard == true)
            seen_menu = nil
            fablex.domains.ui.on_menu_event(function(ev) seen_menu = ev.menu_id .. ":" .. ev.kind end)

            -- Economy (read-only observer; modifications use fablex.pipeline)
            seen_price = 0
            fablex.domains.economy.on_price_calc(function(ev)
                seen_price = ev.base_price
            end)

            -- NPC Social
            fablex.domains.npc_social.set_memory_flag("mayor", "met", 1)
            assert(fablex.domains.npc_social.get_memory_flag("mayor", "met") == 1)
            fablex.domains.npc_social.set_settlement_reputation("bowerstone", 50.0)
            assert(fablex.domains.npc_social.get_settlement_reputation("bowerstone") == 50.0)

            -- Combat (read-only observer; modifications use fablex.pipeline)
            fablex.domains.combat.override_weapon_stat("sword_iron", "damage", 99.0)
            assert(fablex.domains.combat.get_weapon_stat_override("sword_iron", "damage") == 99.0)
            seen_damage = 0
            fablex.domains.combat.on_damage(function(ev)
                seen_damage = ev.base_damage
            end)

            -- World
            seen_quest = 0
            fablex.domains.world.on_quest_stage(function(ev) seen_quest = ev.new_stage end)
            fablex.domains.world.set_quest_stage("main_01", 40)
            assert(fablex.domains.world.get_quest_stage("main_01") == 40)
            assert(seen_quest == 40)
            fablex.domains.world.set_time_of_day(14.5)
            fablex.domains.world.set_weather_override("rain")
        "#,
        None,
        None,
    )
    .unwrap();

    // Verify bridge callbacks fired back cleanly into Rust!
    let mut price_ev = PriceCalcEvent {
        shop_id: "shop1".to_owned(),
        item_id: "potion".to_owned(),
        is_buying: true,
        base_price: 50,
        final_price: 50,
        reputation_modifier: 1.0,
    };
    let _ = bridge.mock_economy().trigger_price_calc(&mut price_ev);
    assert_eq!(price_ev.final_price, 50);
    assert_eq!(
        host.eval_json_in_mod("domain_mod", "chk_price", "return seen_price")
            .unwrap(),
        json!(50)
    );

    let mut dmg_ev = CombatDamageEvent {
        attacker: EntityHandle(1),
        defender: EntityHandle(2),
        damage_kind: DamageKind::Melee,
        base_damage: 25.0,
        final_damage: 25.0,
        is_critical: false,
    };
    let _ = bridge.mock_combat().trigger_damage(&mut dmg_ev);
    assert_eq!(dmg_ev.final_damage, 25.0);
    assert_eq!(
        host.eval_json_in_mod("domain_mod", "chk_damage", "return seen_damage")
            .unwrap(),
        json!(25.0)
    );

    bridge.mock_ui().emit_menu_event(&MenuEvent {
        menu_id: "inventory".to_owned(),
        kind: MenuEventKind::Opened,
    });
    assert_eq!(
        host.eval_json_in_mod("domain_mod", "chk_menu", "return seen_menu")
            .unwrap(),
        json!("inventory:opened")
    );

    // 2. Degraded domain (Combat disabled) -> fablex.domains.combat == nil while world works!
    let degraded_bridge = Arc::new(
        MockEngineBridge::new()
            .with_all_mock_domains()
            .with_domain_enabled(DomainId::Combat, false),
    );
    let degraded_host = ScriptHost::new(ScriptHostOptions {
        engine_bridge: degraded_bridge,
        ..Default::default()
    });
    degraded_host
        .load_inline_mod(
            "graceful_mod",
            "scripts/main.lua",
            r#"
                assert(fablex.mod.has_domain("combat") == false)
                assert(fablex.domains.combat == nil, "degraded domain must expose nil")
                assert(fablex.mod.has_domain("world") == true)
                fablex.domains.world.set_quest_stage("q_ok", 10)
            "#,
            None,
            None,
        )
        .unwrap();
}

#[test]
fn atomic_hot_reload_and_transaction_rollback_leave_zero_leaks() {
    let tmp = TempDir::new().unwrap();
    let mod_dir = tmp.path().join("reloadable");
    std::fs::create_dir_all(mod_dir.join("scripts")).unwrap();
    let main_lua = mod_dir.join("scripts/main.lua");

    std::fs::write(
        &main_lua,
        r#"
            leaked_global = "v1"
            fablex.hooks.on("tick", function(ctx) ctx.data.ver = "v1" end)
            fablex.events.on("ping", function() fablex.log.info("v1_ping") end)
            fablex.pipeline("combat.damage"):add(function() return 10.0 end)
        "#,
    )
    .unwrap();

    let mf = ModManifest::from_json_value(
        json!({
            "schema_version": 1,
            "mod_id": "reloadable",
            "name": "Reloadable",
            "version": "1.0.0",
            "abi_version": format!("{FABLEX_ABI_MAJOR}.{FABLEX_ABI_MINOR}"),
            "tiers": { "scripts": ["scripts/main.lua"] }
        }),
        None,
        None,
    )
    .unwrap();

    let bridge = Arc::new(MockEngineBridge::new().with_all_mock_domains());
    let host = ScriptHost::new(ScriptHostOptions {
        engine_bridge: Arc::clone(&bridge) as Arc<dyn EngineBridge>,
        ..Default::default()
    });

    let mut tx = TransactionLog::new();
    host.load_resolved_mods(
        &[ResolvedMod {
            mod_id: "reloadable".to_owned(),
            priority: 0,
            manifest: mf.clone(),
            mod_dir: Some(mod_dir.clone()),
            real_path: None,
            source_mod_name: None,
        }],
        Some(&mut tx),
    );
    tx.commit();

    // Verify v1 works
    let dmg_ctx = HookContext::new(HookPoint::CombatDamage);
    assert_eq!(
        host.evaluate_pipeline("combat.damage", 20.0, &dmg_ctx)
            .value,
        30.0
    );

    // Update main.lua on disk to v2 WITHOUT setting `leaked_global`
    std::fs::write(
        &main_lua,
        r#"
            assert(leaked_global == nil, "hot-reload must drop old VM globals cleanly")
            fablex.hooks.on("tick", function(ctx) ctx.data.ver = "v2" end)
            fablex.events.on("ping", function() fablex.log.info("v2_ping") end)
            fablex.pipeline("combat.damage"):add(function() return 50.0 end)
        "#,
    )
    .unwrap();

    host.reload_mod("reloadable").expect("hot-reload v2");

    // Only ONE tick callback, ONE event handler, and ONE pipeline handler exist (zero v1 duplicates!)
    assert_eq!(host.multiplexer().count_for(&HookPoint::Tick), 1);
    assert_eq!(host.event_bus().subscriber_count("ping"), 1);
    assert_eq!(host.pipelines().count_for("combat.damage"), 1);

    let mut tick_ctx = HookContext::tick(0.016);
    host.dispatch_hook(&HookPoint::Tick, &mut tick_ctx);
    assert_eq!(
        tick_ctx.data.get("ver"),
        Some(&HookValue::String("v2".to_owned()))
    );

    assert_eq!(
        host.evaluate_pipeline("combat.damage", 20.0, &dmg_ctx)
            .value,
        70.0
    );

    let _ = host.event_bus().emit("ping", &json!(null)).unwrap();
    assert!(!host.logs().iter().any(|l| l.message == "v1_ping"));
    assert!(host.logs().iter().any(|l| l.message == "v2_ping"));

    // TransactionLog rollback unloads VM & detaches callbacks cleanly
    let mut fail_tx = TransactionLog::new();
    let host2 = ScriptHost::with_mock_bridge();
    host2.load_resolved_mods(
        &[ResolvedMod {
            mod_id: "reloadable".to_owned(),
            priority: 0,
            manifest: mf,
            mod_dir: Some(mod_dir),
            real_path: None,
            source_mod_name: None,
        }],
        Some(&mut fail_tx),
    );
    assert_eq!(host2.multiplexer().count_for(&HookPoint::Tick), 1);
    let rb = fail_tx.rollback("on_world_pre_init failed", ["reloadable".to_owned()]);
    assert_eq!(rb.diagnostic.code, ErrorCode::FxE407);
    assert_eq!(host2.multiplexer().count_for(&HookPoint::Tick), 0);
    assert_eq!(host2.event_bus().total_subscriptions(), 0);
    assert_eq!(host2.pipelines().total_count(), 0);
}

#[test]
fn pathological_string_patterns_hit_the_quota_instead_of_freezing() {
    let host = ScriptHost::with_mock_bridge();
    let limits = LuaLimits {
        max_memory_bytes: 4 * 1024 * 1024,
        max_instructions_per_call: 1_000_000,
        ..LuaLimits::default()
    };

    // Stock string.find would backtrack for minutes here; pcall must not swallow FX-E402.
    let started = std::time::Instant::now();
    let err = host
        .load_inline_mod(
            "regex_bomb_mod",
            "scripts/main.lua",
            r#"
                local s = string.rep("a", 100000)
                for _, f in ipairs({ string.find, string.match, string.gsub }) do
                    pcall(f, s, ".-.-.-.-b", f == string.gsub and "" or nil)
                end
                for _ in pcall(string.gmatch, s, ".-.-.-.-b") do end
            "#,
            Some(limits),
            None,
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::FxE402);
    assert!(host.is_quarantined("regex_bomb_mod"));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "quota took {:?} to fire",
        started.elapsed()
    );

    // Ordinary string work stays well inside the default budget.
    host.load_inline_mod(
        "normal_strings_mod",
        "scripts/main.lua",
        r#"
            assert(package.searchpath == nil, "package.searchpath must be stripped")
            local csv = string.rep("name,value,42\n", 500)
            local n = 0
            for a, b, c in csv:gmatch("(%w+),(%w+),(%d+)") do n = n + tonumber(c) end
            assert(n == 42 * 500)
            local trimmed = ("   hi   "):match("^%s*(.-)%s*$")
            assert(trimmed == "hi")
            local out, k = csv:gsub("%d+", function(d) return tostring(d + 1) end)
            assert(k == 500 and out:find("43", 1, true))
        "#,
        Some(limits),
        None,
    )
    .expect("normal string usage must not trip the quota");
}

#[test]
fn event_bus_emit_shares_the_subscriber_list() {
    use fablex_script::EventBus;
    let bus = EventBus::new();
    let hits = Arc::new(Mutex::new(0usize));
    for i in 0..1_000 {
        let hits = Arc::clone(&hits);
        bus.subscribe(
            format!("mod_{i}"),
            "frame",
            Arc::new(move |_topic, _payload| *hits.lock().unwrap() += 1),
        )
        .unwrap();
    }
    for _ in 0..100 {
        assert_eq!(bus.emit("frame", &json!(null)).unwrap(), 1_000);
    }
    assert_eq!(*hits.lock().unwrap(), 100_000);
    assert_eq!(bus.detach_mod("mod_7"), 1);
    assert_eq!(bus.subscriber_count("frame"), 999);
    assert_eq!(bus.emit("nobody", &json!(1)).unwrap(), 0);
}

fn disk_mod(tmp: &TempDir, mod_id: &str, main_lua: &str) -> (ResolvedMod, std::path::PathBuf) {
    let mod_dir = tmp.path().join(mod_id);
    std::fs::create_dir_all(mod_dir.join("scripts")).unwrap();
    let main = mod_dir.join("scripts/main.lua");
    std::fs::write(&main, main_lua).unwrap();
    let manifest = ModManifest::from_json_value(
        json!({
            "schema_version": 1,
            "mod_id": mod_id,
            "name": mod_id,
            "version": "1.0.0",
            "abi_version": format!("{FABLEX_ABI_MAJOR}.{FABLEX_ABI_MINOR}"),
            "tiers": { "scripts": ["scripts/main.lua"] }
        }),
        None,
        None,
    )
    .unwrap();
    (
        ResolvedMod {
            mod_id: mod_id.to_owned(),
            priority: 0,
            manifest,
            mod_dir: Some(mod_dir),
            real_path: None,
            source_mod_name: None,
        },
        main,
    )
}

#[test]
fn hot_reload_with_a_syntax_error_keeps_the_previous_version_running() {
    let tmp = TempDir::new().unwrap();
    let (resolved, main) = disk_mod(&tmp, "typo_mod", "VERSION = 1\n");
    let host = ScriptHost::with_mock_bridge();
    host.load_resolved_mods(&[resolved], None);

    std::fs::write(&main, "VERSION = 2\nlocal x = = 3\n").unwrap();
    let diag = host
        .reload_mod("typo_mod")
        .expect_err("syntax error is reported");
    assert_eq!(diag.code, ErrorCode::FxE401);
    assert!(
        diag.why.contains("main.lua") && diag.why.contains(":2:"),
        "diagnostic names the file and line: {}",
        diag.why
    );
    assert!(diag.why.contains("still running"), "{}", diag.why);
    assert!(!host.is_quarantined("typo_mod"));
    assert_eq!(
        host.eval_json_in_mod("typo_mod", "probe", "return VERSION")
            .unwrap(),
        json!(1),
        "the old VM keeps running"
    );

    std::fs::write(&main, "VERSION = 3\n").unwrap();
    host.reload_mod("typo_mod").expect("fixed script reloads");
    assert_eq!(
        host.eval_json_in_mod("typo_mod", "probe", "return VERSION")
            .unwrap(),
        json!(3)
    );
}

#[test]
fn hot_reload_preserves_save_disabled_vm_until_compatible_load() {
    let tmp = TempDir::new().unwrap();
    let (saved, main) = disk_mod(
        &tmp,
        "saved_mod",
        "LOADS = 0; function on_load() LOADS = LOADS + 1 end",
    );
    let (neighbor, other) = disk_mod(&tmp, "neighbor", "VERSION = 1");
    let host = ScriptHost::with_mock_bridge();
    host.load_resolved_mods(&[saved, neighbor], None);
    host.set_save_disabled_mods(["saved_mod".to_owned()].into());
    std::fs::write(main, "fablex.cosave.set('version', 2)").unwrap();
    std::fs::write(other, "VERSION = 2").unwrap();

    let diag = host.reload_mod("saved_mod").unwrap_err();
    assert!(diag.what.contains("disabled for this save"));
    host.reload_mod("neighbor").unwrap();
    assert_eq!(
        host.eval_json_in_mod("neighbor", "probe", "return VERSION")
            .unwrap(),
        json!(2)
    );

    // Match the save loader's policy update followed by on_load dispatch.
    host.set_save_disabled_mods(Default::default());
    let _ = host.dispatch_lifecycle_global("on_load", None);
    assert_eq!(
        host.eval_json_in_mod("saved_mod", "probe", "return LOADS")
            .unwrap(),
        json!(1)
    );
    host.reload_mod("saved_mod").unwrap();
    assert_eq!(
        host.eval_json_in_mod("saved_mod", "probe", "return fablex.cosave.get('version')")
            .unwrap(),
        json!(2)
    );
}

#[test]
fn hot_reload_replays_lifecycle_reached_so_far_then_on_reload() {
    let tmp = TempDir::new().unwrap();
    let script = r#"
        CALLS = {}
        function on_init() CALLS[#CALLS + 1] = "init" end
        function on_world_pre_init() CALLS[#CALLS + 1] = "pre_init" end
        function on_world_ready() CALLS[#CALLS + 1] = "world_ready" end
        function on_reload() CALLS[#CALLS + 1] = "reload" end
    "#;
    let (resolved, _main) = disk_mod(&tmp, "lifecycle_mod", script);
    let host = ScriptHost::with_mock_bridge();
    host.load_resolved_mods(&[resolved], None);

    // Before the world is ready, a reload only replays what has happened.
    let _ = host.dispatch_lifecycle_global("on_init", None);
    host.reload_mod("lifecycle_mod").unwrap();
    assert_eq!(
        host.eval_json_in_mod("lifecycle_mod", "probe", "return CALLS")
            .unwrap(),
        json!(["init", "reload"])
    );

    let _ = host.dispatch_lifecycle_global("on_world_pre_init", None);
    let _ = host.dispatch_lifecycle_global("on_world_ready", None);
    host.reload_mod("lifecycle_mod").unwrap();
    assert_eq!(
        host.eval_json_in_mod("lifecycle_mod", "probe", "return CALLS")
            .unwrap(),
        json!(["init", "pre_init", "world_ready", "reload"])
    );
}

#[test]
fn hot_reload_without_lifecycle_globals_is_fine() {
    let tmp = TempDir::new().unwrap();
    let (resolved, _main) = disk_mod(&tmp, "plain_mod", "X = 1\n");
    let host = ScriptHost::with_mock_bridge();
    host.load_resolved_mods(&[resolved], None);
    let _ = host.dispatch_lifecycle_global("on_world_ready", None);
    host.reload_mod("plain_mod").unwrap();
    assert!(!host.is_quarantined("plain_mod"));
}

#[cfg(unix)]
#[test]
fn entry_script_linked_outside_the_mod_is_refused() {
    let tmp = TempDir::new().unwrap();
    let outside = tmp.path().join("elsewhere.lua");
    std::fs::write(&outside, "fablex.log.info('outside')\n").unwrap();
    let mod_dir = tmp.path().join("linked");
    std::fs::create_dir_all(mod_dir.join("scripts")).unwrap();
    std::os::unix::fs::symlink(&outside, mod_dir.join("scripts/main.lua")).unwrap();

    let mf = ModManifest::from_json_value(
        json!({
            "schema_version": 1,
            "mod_id": "linked",
            "name": "Linked",
            "version": "1.0.0",
            "abi_version": format!("{FABLEX_ABI_MAJOR}.{FABLEX_ABI_MINOR}"),
            "tiers": { "scripts": ["scripts/main.lua"] }
        }),
        None,
        None,
    )
    .unwrap();
    let host = ScriptHost::with_mock_bridge();
    host.load_resolved_mods(
        &[ResolvedMod {
            mod_id: "linked".to_owned(),
            priority: 0,
            manifest: mf,
            mod_dir: Some(mod_dir),
            real_path: None,
            source_mod_name: None,
        }],
        None,
    );
    assert!(host.is_quarantined("linked"));
    let diags = host.diagnostics();
    assert!(
        diags
            .iter()
            .any(|d| d.code == ErrorCode::FxE401 && d.what.contains("outside the mod's folder")),
        "{diags:#?}"
    );
    assert!(!host.logs().iter().any(|l| l.message == "outside"));
}

#[test]
fn drop_in_lua_mod_auto_discovers_scripts_init_lua_without_tiers_declaration() {
    let tmp = TempDir::new().unwrap();
    let mod_dir = tmp.path().join("dropin_init");
    std::fs::create_dir_all(mod_dir.join("scripts")).unwrap();
    std::fs::write(
        mod_dir.join("scripts/init.lua"),
        "DROPIN_BOOTED = 42\nfablex.log.info('dropin init loaded')\n",
    )
    .unwrap();

    // Minimal 4-field manifest omitting abi_version and tiers completely.
    let mf = ModManifest::from_json_value(
        json!({
            "schema_version": 1,
            "mod_id": "dropin_init",
            "name": "Drop-In Init",
            "version": "1.0.0"
        }),
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        fablex_script::default_entry_script(&mod_dir),
        Some("scripts/init.lua")
    );

    let host = ScriptHost::with_mock_bridge();
    host.load_resolved_mods(
        &[ResolvedMod {
            mod_id: "dropin_init".to_owned(),
            priority: 0,
            manifest: mf,
            mod_dir: Some(mod_dir),
            real_path: None,
            source_mod_name: None,
        }],
        None,
    );

    assert!(!host.is_quarantined("dropin_init"));
    assert_eq!(
        host.eval_json_in_mod("dropin_init", "probe", "return DROPIN_BOOTED")
            .unwrap(),
        json!(42)
    );
}

#[test]
fn detached_callbacks_are_collectible_and_dispatchers_do_not_retain_the_host() {
    let host = ScriptHost::with_mock_bridge();
    let mux = Arc::downgrade(host.multiplexer());
    let bus = Arc::downgrade(host.event_bus());
    host.load_inline_mod(
        "owner",
        "owner.lua",
        r#"
        local refs = setmetatable({}, {__mode="v"})
        local function exercise(i)
            local fn = function() return i end
            refs[i] = fn
            local id = fablex.events.on("probe", fn)
            assert(fablex.events.off(id) and not fablex.events.off(id))
            id = fablex.config.on_change(fn)
            assert(fablex.events.off(id))
            id = fablex.hooks.on("tick", fn)
            assert(fablex.hooks.off(id) and not fablex.hooks.off(id))
            assert(not pcall(fablex.events.on, "", fn))
        end
        for i=1,32 do exercise(i) end
        collectgarbage("collect")
        collectgarbage("collect")
        assert(next(refs) == nil)
        fablex.events.on("probe", function() end)
        fablex.config.on_change(function() end)
        fablex.hooks.on("tick", function() end)
    "#,
        None,
        None,
    )
    .unwrap();
    for _ in 0..8 {
        host.reload_mod("owner").unwrap();
        assert_eq!(host.event_bus().subscriber_count("probe"), 1);
        assert_eq!(host.multiplexer().count_for(&HookPoint::Tick), 1);
    }
    drop(host);
    assert!(mux.upgrade().is_none());
    assert!(bus.upgrade().is_none());
}

#[test]
fn subscription_snapshots_keep_detached_callbacks_alive_only_through_dispatch() {
    for (api, topic) in [("events", "probe"), ("hooks", "tick")] {
        let host = ScriptHost::with_mock_bridge();
        host.load_inline_mod(
            "owner",
            "owner.lua",
            &format!(
                r#"
            local api = fablex.{api}
            refs = setmetatable({{}}, {{__mode="v"}})
            calls = ""
            local first, second
            local function one()
                assert(api.off(first) and api.off(second))
                collectgarbage("collect")
                assert(refs[1] and refs[2])
                calls = calls .. "1"
            end
            local function two() calls = calls .. "2" end
            refs[1], refs[2] = one, two
            first = api.on("{topic}", one)
            second = api.on("{topic}", two)
        "#
            ),
            None,
            None,
        )
        .unwrap();
        for _ in 0..2 {
            if api == "events" {
                host.event_bus().emit(topic, &json!({})).unwrap();
            } else {
                host.dispatch_hook(&HookPoint::Tick, &mut HookContext::tick(0.016));
            }
        }
        let calls = host
            .eval_json_in_mod(
                "owner",
                "check",
                r#"
            collectgarbage("collect")
            collectgarbage("collect")
            assert(next(refs) == nil)
            return calls
        "#,
            )
            .unwrap();
        assert_eq!(calls, json!("12"));
    }
}

#[test]
fn handles_are_owner_scoped_and_host_drop_preserves_external_registrations() {
    let host = ScriptHost::with_mock_bridge();
    let mux = host.multiplexer().clone();
    let bus = host.event_bus().clone();
    host.load_inline_mod(
        "owner",
        "owner.lua",
        r#"
        hook = fablex.hooks.on("tick", function() end)
        sub = fablex.events.on("probe", function() end)
    "#,
        None,
        None,
    )
    .unwrap();
    let ids = host
        .eval_json_in_mod("owner", "ids", "return {hook, sub}")
        .unwrap();
    host.load_inline_mod(
        "other",
        "other.lua",
        &format!(
            "assert(not fablex.hooks.off({})); assert(not fablex.events.off({}))",
            ids[0], ids[1]
        ),
        None,
        None,
    )
    .unwrap();
    assert_eq!(mux.count_for(&HookPoint::Tick), 1);
    assert_eq!(bus.subscriber_count("probe"), 1);
    host.unload_mod("owner");
    assert_eq!(mux.count_for(&HookPoint::Tick), 0);
    assert_eq!(bus.subscriber_count("probe"), 0);
    host.load_inline_mod(
        "owner",
        "again.lua",
        r#"
        fablex.hooks.on("tick", function() end)
        fablex.events.on("probe", function() end)
    "#,
        None,
        None,
    )
    .unwrap();
    let native = mux.register(
        "owner",
        HookPoint::Tick,
        0,
        Arc::new(|_| fablex_bridge_api::HookControl::Continue),
    );
    let deliveries = Arc::new(Mutex::new(0));
    let seen = deliveries.clone();
    let external = bus
        .subscribe(
            "owner",
            "probe",
            Arc::new(move |_, _| *seen.lock().unwrap() += 1),
        )
        .unwrap();
    host.eval_json_in_mod(
        "owner",
        "external",
        &format!(
            "assert(not fablex.events.off({external})); assert(not fablex.hooks.off({}))",
            native.raw()
        ),
    )
    .unwrap();
    assert_eq!(bus.emit("probe", &json!({})).unwrap(), 2);
    assert_eq!(*deliveries.lock().unwrap(), 1);
    drop(host);
    assert_eq!(bus.emit("probe", &json!({})).unwrap(), 1);
    assert_eq!(*deliveries.lock().unwrap(), 2);
    assert_eq!(mux.count_for(&HookPoint::Tick), 1);
    assert_eq!(bus.subscriber_count("probe"), 1);
    assert!(mux.detach_handle(native));
    assert!(bus.unsubscribe(external));
}

#[test]
fn self_detached_listener_is_collectible_after_a_nested_quota_trip() {
    use fablex_script::{FrameEvent, FrameSettings};
    use std::time::Duration;

    let host = ScriptHost::with_mock_bridge();
    host.set_frame_settings(FrameSettings {
        budget: Duration::ZERO,
        slow_mod: Duration::ZERO,
        throttle_slow_mods: false,
    });
    host.load_inline_mod(
        "busy",
        "busy.lua",
        r#"
        refs = setmetatable({}, {__mode="v"})
        finished = 0
        local id
        local function listener()
            assert(fablex.events.off(id))
            assert(not fablex.events.off(id))
            local n = 0
            for i = 1, 12000 do n = n + i end
        end
        refs[1] = listener
        id = fablex.events.on("quota.probe", listener)
        function on_tick()
            fablex.events.emit("quota.probe", {})
            finished = finished + 1
        end
    "#,
        Some(LuaLimits {
            max_instructions_per_tick: 5000,
            ..Default::default()
        }),
        None,
    )
    .unwrap();
    host.load_inline_mod(
        "healthy",
        "healthy.lua",
        r#"
        hits, ticks = 0, 0
        fablex.events.on("quota.probe", function() hits = hits + 1 end)
        function on_tick() ticks = ticks + 1 end
    "#,
        None,
        None,
    )
    .unwrap();

    let first = host.run_frame(1.0 / 60.0);
    let trips: Vec<_> = first
        .events
        .iter()
        .filter_map(|event| match event {
            FrameEvent::TickOverBudget {
                mod_id, strikes, ..
            } => Some((mod_id.as_str(), *strikes)),
            _ => None,
        })
        .collect();
    assert_eq!(trips, [("busy", 1)]);
    assert_eq!(host.event_bus().subscriber_count("quota.probe"), 1);
    assert_eq!(
        host.eval_json_in_mod(
            "busy",
            "collect",
            r#"
        collectgarbage("collect")
        collectgarbage("collect")
        assert(next(refs) == nil)
        return finished
    "#
        )
        .unwrap(),
        json!(0)
    );
    let second = host.run_frame(1.0 / 60.0);
    assert!(!second
        .events
        .iter()
        .any(|e| matches!(e, FrameEvent::TickOverBudget { .. })));
    assert_eq!(
        host.eval_json_in_mod("busy", "done", "return finished")
            .unwrap(),
        json!(1)
    );
    assert_eq!(
        host.eval_json_in_mod("healthy", "counts", "return {hits, ticks}")
            .unwrap(),
        json!([2, 2])
    );
}

fn reentrant_teardown_blocks_late_registration(drop_host: bool) {
    let host = ScriptHost::with_mock_bridge();
    let bus = host.event_bus().clone();
    let mux = host.multiplexer().clone();
    let pipelines = host.pipelines().clone();
    host.load_inline_mod(
        "owner",
        "owner.lua",
        r#"
        fablex.events.on("go", function()
            fablex.events.emit("stop", {})
            local function late() end
            pcall(fablex.events.on, "late", late)
            pcall(fablex.config.on_change, late)
            pcall(fablex.hooks.on, "tick", late)
            pcall(function() fablex.pipeline("economy.price"):constant("add", 10) end)
            pcall(function() fablex.pipeline("economy.price"):add(late) end)
        end)
    "#,
        None,
        None,
    )
    .unwrap();
    let slot = Arc::new(Mutex::new(Some(host)));
    let teardown = slot.clone();
    let stops = Arc::new(Mutex::new(0));
    let observed = stops.clone();
    let stop = bus
        .subscribe(
            "external",
            "stop",
            Arc::new(move |_, _| {
                *observed.lock().unwrap() += 1;
                let host = teardown.lock().unwrap().take().unwrap();
                if drop_host {
                    drop(host);
                } else {
                    host.unload_mod("owner");
                    teardown.lock().unwrap().replace(host);
                }
            }),
        )
        .unwrap();
    let external = mux.register(
        "external",
        HookPoint::Tick,
        0,
        Arc::new(|_| fablex_bridge_api::HookControl::Continue),
    );
    assert_eq!(bus.emit("go", &json!({})).unwrap(), 1);
    assert_eq!(*stops.lock().unwrap(), 1);
    assert_eq!(slot.lock().unwrap().is_none(), drop_host);
    assert_eq!(bus.subscriber_count("go"), 0);
    assert!(bus.unsubscribe(stop));
    assert!(mux.detach_handle(external));
    assert_eq!(pipelines.total_count(), 0);
    assert_eq!(
        (
            bus.subscriber_count("late"),
            bus.subscriber_count("config.changed"),
            mux.count_for(&HookPoint::Tick)
        ),
        (0, 0, 0)
    );
}

#[test]
fn host_drop_during_emit_rejects_late_registrations() {
    reentrant_teardown_blocks_late_registration(true);
}

#[test]
fn unload_during_emit_rejects_late_registrations() {
    reentrant_teardown_blocks_late_registration(false);
}

fn replace_owner_on_event(host: &Arc<ScriptHost>) -> Arc<Mutex<usize>> {
    let weak = Arc::downgrade(host);
    let replacements = Arc::new(Mutex::new(0));
    let observed = replacements.clone();
    host.event_bus()
        .subscribe(
            "external",
            "replace",
            Arc::new(move |_, _| {
                weak.upgrade().unwrap().reload_mod("owner").unwrap();
                *observed.lock().unwrap() += 1;
            }),
        )
        .unwrap();
    replacements
}

#[test]
fn reentrant_reload_discards_the_retired_owners_fault_and_interop_result() {
    let host = Arc::new(ScriptHost::with_mock_bridge());
    host.load_inline_mod(
        "owner",
        "owner.lua",
        r#"
        hits = 0
        fablex.events.on("ping", function() hits = hits + 1 end)
        fablex.events.on("go", function()
            fablex.events.emit("replace", {})
            error("retired callback failed")
        end)
        fablex.interop.provide("api", "1.0.0", {
            replace = function()
                fablex.events.emit("replace", {})
                return "stale"
            end,
            check = function() return "fresh" end
        })
    "#,
        None,
        None,
    )
    .unwrap();

    let replacements = replace_owner_on_event(&host);
    assert_eq!(host.event_bus().emit("go", &json!({})).unwrap(), 1);
    assert_eq!(*replacements.lock().unwrap(), 1);
    assert!(!host.is_quarantined("owner"));
    assert!(host.diagnostics().is_empty(), "{:?}", host.diagnostics());
    assert_eq!(host.event_bus().emit("ping", &json!({})).unwrap(), 1);
    assert_eq!(
        host.eval_json_in_mod("owner", "hits", "return hits")
            .unwrap(),
        json!(1)
    );

    let result = host.interop().call(
        "consumer",
        ModSide::Lua,
        "owner/api",
        None,
        "replace",
        &json!({}),
    );
    assert!(matches!(
        result,
        Err(fablex_script::InteropError::ProviderUnavailable(_))
    ));
    assert_eq!(*replacements.lock().unwrap(), 2);
    assert_eq!(
        host.interop()
            .call(
                "consumer",
                ModSide::Lua,
                "owner/api",
                None,
                "check",
                &json!({})
            )
            .unwrap(),
        json!("fresh")
    );
    assert!(!host.is_quarantined("owner"));
    assert!(host.diagnostics().is_empty(), "{:?}", host.diagnostics());
}

fn reloading_owner(source: &str) -> (Arc<ScriptHost>, Arc<Mutex<usize>>) {
    let host = Arc::new(ScriptHost::with_mock_bridge());
    host.load_inline_mod(
        "owner",
        "owner.lua",
        &format!(
            r#"
        hits = 0
        fablex.events.on("ping", function() hits = hits + 1 end)
        {source}
    "#
        ),
        None,
        None,
    )
    .unwrap();
    let replacements = replace_owner_on_event(&host);
    (host, replacements)
}

fn assert_replacement_receives_ping(host: &ScriptHost, replacements: &Mutex<usize>) {
    assert_eq!(*replacements.lock().unwrap(), 1);
    assert_eq!(
        host.supervisor_state("owner"),
        fablex_script::SupervisorState::Running
    );
    assert_eq!(host.event_bus().emit("ping", &json!({})).unwrap(), 1);
    assert_eq!(
        host.eval_json_in_mod("owner", "hits", "return hits")
            .unwrap(),
        json!(1)
    );
}

#[test]
fn retired_owner_invalid_pipeline_calls_cannot_suspend_replacement() {
    let (host, replacements) = reloading_owner(
        r#"
        fablex.events.on("go", function()
            local p = fablex.pipeline("economy.price")
            fablex.events.emit("replace", {})
            for i = 1, 3 do
                pcall(function() p:constant("bogus", 10) end)
            end
        end)
    "#,
    );
    assert_eq!(host.event_bus().emit("go", &json!({})).unwrap(), 1);
    assert_replacement_receives_ping(&host, &replacements);
}

#[test]
fn retired_owner_hook_cannot_cancel_or_charge_replacement() {
    let (host, replacements) = reloading_owner(
        r#"
        fablex.hooks.on("tick", function(ctx)
            fablex.events.emit("replace", {})
            ctx.cancelled = true
        end)
    "#,
    );
    let mut ctx = HookContext::tick(0.016);
    host.dispatch_hook(&HookPoint::Tick, &mut ctx);
    assert_replacement_receives_ping(&host, &replacements);
    let calls = host
        .frame_stats()
        .into_iter()
        .find(|s| s.mod_id == "owner")
        .map_or(0, |s| s.shared_tick_calls);
    assert_eq!((ctx.cancelled, calls), (false, 0));
}

#[test]
fn retired_owner_tick_cannot_charge_replacement() {
    let (host, replacements) = reloading_owner(
        r#"
        function on_tick()
            fablex.events.emit("replace", {})
        end
    "#,
    );
    host.run_frame(0.016);
    assert_replacement_receives_ping(&host, &replacements);
    let calls = host
        .frame_stats()
        .into_iter()
        .find(|s| s.mod_id == "owner")
        .map_or(0, |s| s.tick_calls);
    assert_eq!(calls, 0);
}

fn completed_tick_owner(heavy: bool) -> Arc<ScriptHost> {
    let host = Arc::new(ScriptHost::with_mock_bridge());
    host.set_supervisor_policy(fablex_script::SupervisorPolicy {
        strikes_to_suspend: 1,
        ..Default::default()
    });
    let work = if heavy {
        "local n = 0; for i = 1, 12000 do n = n + i end"
    } else {
        ""
    };
    host.load_inline_mod(
        "owner",
        "owner.lua",
        &format!(
            r#"
        hits = 0
        fablex.events.on("ping", function() hits = hits + 1 end)
        fablex.hooks.on("tick", function() {work} end)
    "#
        ),
        Some(LuaLimits {
            max_instructions_per_tick: 5000,
            ..Default::default()
        }),
        None,
    )
    .unwrap();
    host
}

fn check_completed_tick_reload(heavy: bool) {
    let host = completed_tick_owner(heavy);
    let replacements = replace_owner_on_event(&host);
    let weak = Arc::downgrade(&host);
    let _handle = host.multiplexer().register(
        "external",
        HookPoint::Tick,
        10,
        Arc::new(move |_| {
            let host = weak.upgrade().unwrap();
            assert!(host
                .frame_stats()
                .iter()
                .any(|s| s.mod_id == "owner" && s.shared_tick_calls == 1));
            host.event_bus().emit("replace", &json!({})).unwrap();
            fablex_bridge_api::HookControl::Continue
        }),
    );
    let report = host.run_frame(0.016);
    assert!(!report.events.iter().any(|e| matches!(e, fablex_script::FrameEvent::TickOverBudget { mod_id, .. } if mod_id == "owner")));
    assert!(host
        .frame_stats()
        .iter()
        .filter(|s| s.mod_id == "owner")
        .all(|s| s.runs == 0 && s.shared_tick_calls == 0));

    assert_replacement_receives_ping(&host, &replacements);
    assert!(host
        .frame_stats()
        .iter()
        .any(|s| s.mod_id == "owner" && s.runs == 1 && s.shared_tick_calls == 0));
}

#[test]
fn retired_owner_completed_tick_cost_cannot_follow_reload() {
    let control = completed_tick_owner(false);
    control.run_frame(0.016);
    assert!(control
        .frame_stats()
        .iter()
        .any(|s| s.mod_id == "owner" && s.runs == 1 && s.shared_tick_calls == 1));
    check_completed_tick_reload(false);
}

#[test]
fn retired_owner_completed_tick_overrun_cannot_suspend_replacement() {
    let control = completed_tick_owner(true);
    let report = control.run_frame(0.016);
    assert!(report.events.iter().any(|e| matches!(e, fablex_script::FrameEvent::TickOverBudget { mod_id, strikes: 1, .. } if mod_id == "owner")));
    assert!(report.events.iter().any(
        |e| matches!(e, fablex_script::FrameEvent::ModSuspended { mod_id, .. } if mod_id == "owner")
    ));
    check_completed_tick_reload(true);
}

/// A handler that only looks at the context must not remove what Lua has no simple type for.
#[test]
fn a_hook_handler_keeps_positions_in_the_context() {
    let host = ScriptHost::with_mock_bridge();
    host.load_inline_mod(
        "watcher",
        "scripts/main.lua",
        r#"
            fablex.hooks.on("tick", function(ctx)
                SEEN = ctx.data.at
                ctx.data.to = { ctx.data.at[1] + 1, 0, 0.5 }
            end)
        "#,
        None,
        None,
    )
    .unwrap();
    let mut ctx = HookContext::tick(0.016);
    let at = fablex_bridge_api::HookValue::Vec3([1.0, 2.0, 3.5]);
    ctx.data.insert("at".to_owned(), at.clone());
    host.dispatch_hook(&HookPoint::Tick, &mut ctx);
    assert_eq!(
        host.eval_json_in_mod("watcher", "check", "return SEEN")
            .unwrap(),
        json!([1.0, 2.0, 3.5])
    );
    assert_eq!(ctx.data.get("at"), Some(&at));
    assert_eq!(
        ctx.data.get("to"),
        Some(&fablex_bridge_api::HookValue::Vec3([2.0, 0.0, 0.5]))
    );
}
