//! Integration tests for `fablex.pipeline`, pure-phase refusal, read-only domain observers,
//! and the console `trace <seam> [count]` command (F-03).

use std::sync::Arc;

use fablex_bridge_api::{
    CombatDamageEvent, DamageKind, EngineBridge, EntityHandle, HookContext, HookPoint, HookValue,
    MockEngineBridge, PriceCalcEvent,
};
use fablex_script::{Console, ScriptHost, ScriptHostOptions};

fn price_context() -> HookContext {
    let mut ctx = HookContext::new(HookPoint::PriceCalc);
    ctx.data.insert(
        "shop_id".to_owned(),
        HookValue::String("bowerstone".to_owned()),
    );
    ctx.data.insert(
        "item_id".to_owned(),
        HookValue::String("fable:sword".to_owned()),
    );
    ctx.data
        .insert("is_buying".to_owned(), HookValue::Bool(true));
    ctx.data.insert("base_price".to_owned(), HookValue::Int(25));
    ctx
}

#[test]
fn three_mods_produce_the_same_price_in_all_six_load_orders() {
    let mods = [
        (
            "fees",
            r#"
            local p = fablex.pipeline("economy.price")
            p:add(function(ev)
                if ev.is_buying then return 10 end
            end)
            "#,
        ),
        (
            "economy",
            r#"
            local p = fablex.pipeline("economy.price")
            p:multiply(function(ev) return 1.2 end)
            "#,
        ),
        (
            "cap",
            r#"
            local p = fablex.pipeline("economy.price")
            p:clamp(function(ev) return { min = 5, max = 40 } end)
            "#,
        ),
    ];

    let orders = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];

    let ctx = price_context();
    for order in orders {
        let host = ScriptHost::with_mock_bridge();
        for &idx in &order {
            let (id, src) = mods[idx];
            host.load_inline_mod(id, "main.lua", src, None, None)
                .unwrap();
        }
        // (25 + 10) * 1.2 = 42, clamped to 40 in every single load order.
        let out = host.evaluate_pipeline("economy.price", 25.0, &ctx);
        assert_eq!(out.value, 40.0, "order {order:?} gave {}", out.value);
    }
}

#[test]
fn pure_phase_refuses_mutations_while_post_commit_allows_them() {
    let host = ScriptHost::with_mock_bridge();
    host.load_inline_mod(
        "pure_check",
        "main.lua",
        r#"
        local p = fablex.pipeline("economy.price")
        refused_cosave = false
        refused_event = false
        refused_gameplay = false
        post_ran = false
        p:add(function(ev)
            local ok1, err1 = pcall(function() fablex.cosave.set("bad", 1) end)
            if not ok1 and tostring(err1):find("pure pipeline phase") then
                refused_cosave = true
            end
            local ok2, err2 = pcall(function() fablex.events.emit("x:y", {}) end)
            if not ok2 and tostring(err2):find("pure pipeline phase") then
                refused_event = true
            end
            local ok3, err3 = pcall(function() fablex.player.set_health(50) end)
            if not ok3 and tostring(err3):find("pure pipeline phase") then
                refused_gameplay = true
            end
            return 5
        end)
        p:after(function(ev, res)
            fablex.cosave.set("last_price", res.value)
            fablex.events.emit("pure_check:priced", { value = res.value })
            post_ran = true
        end)
        "#,
        None,
        None,
    )
    .unwrap();

    let out = host.evaluate_pipeline("economy.price", 20.0, &price_context());
    assert_eq!(out.value, 25.0);

    let flags = host
        .eval_json_in_mod(
            "pure_check",
            "chk",
            "return { refused_cosave, refused_event, refused_gameplay, post_ran, fablex.cosave.get('last_price') }",
        )
        .unwrap();
    assert_eq!(flags, serde_json::json!([true, true, true, true, 25.0]));
}

#[test]
fn handle_remove_and_declared_override_enforcement() {
    let host = ScriptHost::with_mock_bridge();
    host.load_inline_mod(
        "undeclared_mod",
        "main.lua",
        r#"
        local p = fablex.pipeline("economy.price")
        local ok, err = pcall(function()
            p:override(function() return 99 end)
        end)
        assert(not ok, "undeclared override must fail")
        assert(tostring(err):find("FX%-E252") ~= nil, "error should mention FX-E252: " .. tostring(err))

        local h = p:constant("add", 7)
        assert(h:remove() == true)
        assert(h:remove() == false)
        "#,
        None,
        None,
    )
    .unwrap();

    assert_eq!(host.pipelines().total_count(), 0);
}

#[test]
fn domain_value_callbacks_are_readonly_observers_naming_pipeline() {
    let bridge = Arc::new(MockEngineBridge::new().with_all_mock_domains());
    let host = ScriptHost::new(ScriptHostOptions {
        engine_bridge: Arc::clone(&bridge) as Arc<dyn EngineBridge>,
        ..Default::default()
    });
    host.load_inline_mod(
        "observer_mod",
        "main.lua",
        r#"
        price_err = ""
        damage_err = ""
        fablex.domains.economy.on_price_calc(function(ev)
            local ok, err = pcall(function() ev.final_price = 999 end)
            assert(not ok)
            price_err = tostring(err)
        end)
        fablex.domains.combat.on_damage(function(ev)
            local ok, err = pcall(function() ev.final_damage = 999 end)
            assert(not ok)
            damage_err = tostring(err)
        end)
        "#,
        None,
        None,
    )
    .unwrap();

    let mut price_ev = PriceCalcEvent {
        shop_id: "s".to_owned(),
        item_id: "i".to_owned(),
        is_buying: true,
        base_price: 50,
        final_price: 50,
        reputation_modifier: 1.0,
    };
    let _ = bridge.mock_economy().trigger_price_calc(&mut price_ev);
    assert_eq!(price_ev.final_price, 50);

    let mut dmg_ev = CombatDamageEvent {
        attacker: EntityHandle(1),
        defender: EntityHandle(2),
        damage_kind: DamageKind::Melee,
        base_damage: 20.0,
        final_damage: 20.0,
        is_critical: false,
    };
    let _ = bridge.mock_combat().trigger_damage(&mut dmg_ev);
    assert_eq!(dmg_ev.final_damage, 20.0);

    let errs = host
        .eval_json_in_mod("observer_mod", "chk", "return { price_err, damage_err }")
        .unwrap();
    let arr = errs.as_array().unwrap();
    assert!(arr[0].as_str().unwrap().contains("fablex.pipeline"));
    assert!(arr[1].as_str().unwrap().contains("fablex.pipeline"));
}

#[test]
fn console_trace_command_enables_and_prints_pipeline_traces() {
    let host = Arc::new(ScriptHost::with_mock_bridge());
    host.load_inline_mod(
        "fees",
        "main.lua",
        r#"fablex.pipeline("economy.price"):constant("add", 10)"#,
        None,
        None,
    )
    .unwrap();
    host.load_inline_mod(
        "economy",
        "main.lua",
        r#"fablex.pipeline("economy.price"):constant("multiply", 1.2)"#,
        None,
        None,
    )
    .unwrap();

    let mut console = Console::new(Arc::clone(&host));
    console.submit("trace economy.price");
    let _ = host.evaluate_pipeline("economy.price", 25.0, &price_context());
    console.submit("trace economy.price 5");

    let view = console.view();
    assert!(
        view.lines.iter().any(|l| l
            .text
            .contains("base(25) -> fees(+10) -> economy(*1.2) = 42")),
        "expected trace line in console output, got: {:?}",
        view.lines.iter().map(|l| &l.text).collect::<Vec<_>>()
    );
}

/// The game works a value out on its own threads, and waits for the answer.
#[test]
fn a_game_value_is_changed_on_any_thread_and_never_waits_for_long() {
    let host = Arc::new(ScriptHost::with_mock_bridge());
    host.load_inline_mod(
        "sale",
        "scripts/main.lua",
        r#"
        fablex.pipeline("economy.price"):multiply(function(ev)
            lease_ok = pcall(fablex.leases.acquire, { kind = "tag", tag = "x" })
            return 2
        end)
        "#,
        None,
        None,
    )
    .unwrap();
    host.run_frame(0.016);
    let ask = {
        let host = Arc::clone(&host);
        move || {
            host.evaluate_game_value("economy.price", 25.0, &price_context())
                .map(|o| o.value)
        }
    };
    assert_eq!(ask(), Some(50.0));
    let on_other = ask.clone();
    assert_eq!(std::thread::spawn(on_other).join().unwrap(), Some(50.0));
    assert_eq!(
        host.eval_json_in_mod("sale", "t", "return lease_ok")
            .unwrap(),
        serde_json::json!(false)
    );

    // While the frame thread is inside Lua, the game goes on with its own value.
    let asked = Arc::new(std::sync::Mutex::new(None));
    let result = Arc::clone(&asked);
    let _ = host.pipelines().register(
        "blocker",
        "combat.damage",
        fablex_scene::PipelineCallback::Add(Arc::new(move |_, _| {
            let ask = ask.clone();
            *result.lock().unwrap() = Some(std::thread::spawn(ask).join().unwrap());
            None
        })),
    );
    let _ = host.evaluate_game_value("combat.damage", 1.0, &price_context());
    assert_eq!(*asked.lock().unwrap(), Some(None));
    let (logs, _) = host.logs_since(0);
    let skipped = logs.iter().filter(|l| l.message.contains("FX-W414"));
    assert_eq!(skipped.count(), 1);
}

#[test]
fn a_seam_without_values_is_named_in_the_log_once() {
    let bridge = MockEngineBridge::new().with_capabilities(["pipeline.combat.damage"]);
    let host = ScriptHost::new(ScriptHostOptions {
        engine_bridge: Arc::new(bridge) as Arc<dyn EngineBridge>,
        ..Default::default()
    });
    let lua = r#"
        for _ = 1, 3 do
            for _, seam in ipairs({ "combat.damage", "combat.damge", "economy.price" }) do
                fablex.pipeline(seam):add(function() return 1 end)
            end
        end
    "#;
    host.load_inline_mod("typo", "scripts/main.lua", lua, None, None)
        .unwrap();
    let (logs, _) = host.logs_since(0);
    let logs: Vec<_> = logs.iter().map(|l| (l.level, &*l.message)).collect();
    assert_eq!(logs.len(), 2, "{logs:?}");
    assert!(logs[0].0 == "warn" && logs[0].1.contains("combat.damge"));
    assert!(logs[0].1.contains("combat.damage, economy.job_reward"));
    assert!(logs[1].0 == "info" && logs[1].1.contains("economy.price"));
}

/// Authors read the names of the `ev` fields there.
#[test]
fn the_reference_page_names_every_field_of_every_seam() {
    let page = include_str!("../../../docs/src/content/docs/reference/lua/pipeline.md");
    for spec in fablex_bridge_api::seams::BUILTIN_SEAMS {
        let line = page
            .lines()
            .find(|l| l.contains(&format!("`{}`:", spec.id)));
        let line = line.unwrap_or_else(|| panic!("{} is not on the page", spec.id));
        let start = line.find(&format!("`{}`:", spec.id)).unwrap();
        let rest = &line[start..];
        for key in spec.context {
            assert!(rest.contains(&format!("`{key}`")), "{} {key}", spec.id);
        }
    }
}
