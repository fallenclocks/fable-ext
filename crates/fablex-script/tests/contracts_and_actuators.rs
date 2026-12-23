//! Integration tests for Shared Contracts (`F-74`) and Actuators (`F-75`).

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use fablex_bridge_api::{
    ActuatorKind, ActuatorRefusalReason, ActuatorStatus, EngineBridge, HookContext, HookPoint,
    MockEngineBridge, PersistenceClass,
};
use fablex_script::actuators::MOD_WORLD_FLAG_PREFIX;
use fablex_script::interop::BUILTIN_CONTRACTS;
use fablex_script::{ModVmStatus, ScriptHost, ScriptHostOptions, SupervisorPolicy};
use serde_json::{json, Value as JsonValue};

fn eval(host: &ScriptHost, mod_id: &str, src: &str) -> JsonValue {
    host.exec_in_mod(mod_id, "test.lua", src)
        .unwrap_or_else(|d| panic!("{mod_id}: {} / {}", d.what, d.why))
}

#[test]
fn f74_three_providers_answer_heat_source_and_zero_providers_return_neutral() {
    let host = ScriptHost::with_mock_bridge();
    host.load_inline_mod("asker", "scripts/main.lua", "", None, None)
        .unwrap();

    // Zero providers: neutral values for every built-in draft contract.
    assert_eq!(
        eval(
            &host,
            "asker",
            "return fablex.contracts.ask('contract.heat_source', { position = {0,0,0}, radius = 5 })"
        ),
        json!(false)
    );
    assert_eq!(
        eval(
            &host,
            "asker",
            "return fablex.contracts.ask('contract.economy.tax', { region = 'oakvale' })"
        ),
        json!(0.0)
    );
    assert_eq!(
        eval(
            &host,
            "asker",
            "return #fablex.contracts.ask('contract.crime.witness', { act = 'theft', position = {0,0,0} })"
        ),
        json!(0)
    );
    assert_eq!(
        eval(
            &host,
            "asker",
            "return #fablex.contracts.ask('contract.reputation.deed', { deed = 'save_child', magnitude = 10 })"
        ),
        json!(0)
    );

    // Three fixture mods answer `contract.heat_source`; only `campfire` is within range.
    host.load_inline_mod(
        "torch_mod",
        "scripts/main.lua",
        r#"fablex.contracts.provide("contract.heat_source", function(q) return q.radius > 20 end)"#,
        None,
        None,
    )
    .unwrap();
    host.load_inline_mod(
        "lantern_mod",
        "scripts/main.lua",
        r#"fablex.contracts.provide("contract.heat_source", function(q) return q.position[1] > 100 end)"#,
        None,
        None,
    )
    .unwrap();
    host.load_inline_mod(
        "campfire_mod",
        "scripts/main.lua",
        r#"fablex.contracts.provide("contract.heat_source", function(q) return q.radius >= 3 end)"#,
        None,
        None,
    )
    .unwrap();

    assert_eq!(
        eval(
            &host,
            "asker",
            "return fablex.contracts.ask('contract.heat_source', { position = {1,2,3}, radius = 4 })"
        ),
        json!(true)
    );
    assert_eq!(
        eval(
            &host,
            "asker",
            "return fablex.contracts.ask('contract.heat_source', { position = {1,2,3}, radius = 1 })"
        ),
        json!(false)
    );

    let listed = eval(&host, "asker", "return fablex.contracts.list()");
    let entry = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "contract.heat_source")
        .expect("contract.heat_source listed");
    assert_eq!(entry["gather"], "any");
    assert_eq!(entry["providers"].as_array().unwrap().len(), 3);
}

#[test]
fn f74_all_gather_rules_purity_and_fault_detachment() {
    let host = ScriptHost::with_mock_bridge();
    host.set_supervisor_policy(SupervisorPolicy {
        window_frames: 600,
        strikes_to_suspend: 1,
        suspend_frames: 60,
        max_suspensions: 0,
        forgive_frames: 600,
    });

    host.load_inline_mod(
        "mod_a",
        "scripts/main.lua",
        r#"
            fablex.contracts.provide("contract.economy.tax", function() return 0.05 end)
            fablex.contracts.provide("mod_a:all_ok", "all", function() return true end)
            fablex.contracts.provide("mod_a:min_cost", "min", function() return 15 end)
            fablex.contracts.provide("mod_a:max_cap", "max", function() return 50 end)
            fablex.contracts.provide("mod_a:first_hint", "first", function() return nil end)
            fablex.contracts.provide("contract.crime.witness", function() return { "101", "102" } end)
        "#,
        None,
        None,
    )
    .unwrap();

    host.load_inline_mod(
        "mod_b",
        "scripts/main.lua",
        r#"
            fablex.contracts.provide("contract.economy.tax", function() return 0.10 end)
            fablex.contracts.provide("mod_a:all_ok", "all", function() return false end)
            fablex.contracts.provide("mod_a:min_cost", "min", function() return 8 end)
            fablex.contracts.provide("mod_a:max_cap", "max", function() return 120 end)
            fablex.contracts.provide("mod_a:first_hint", "first", function() return "oakvale" end)
            fablex.contracts.provide("contract.crime.witness", function() return { "205" } end)
            -- Attempting an actuator inside a contract handler must be refused as pure_phase.
            fablex.contracts.provide("mod_b:pure_check", "first", function()
                local out = fablex.act.show_toast("illegal in pure contract")
                return out.status .. ":" .. tostring(out.reason)
            end)
        "#,
        None,
        None,
    )
    .unwrap();

    host.load_inline_mod(
        "bad_provider",
        "scripts/main.lua",
        r#"
            fablex.contracts.provide("contract.economy.tax", function()
                error("boom inside contract")
            end)
        "#,
        None,
        None,
    )
    .unwrap();

    host.load_inline_mod("caller", "scripts/main.lua", "", None, None)
        .unwrap();

    // Failing provider is skipped for this query while healthy providers sum cleanly (0.05 + 0.10).
    let tax = eval(
        &host,
        "caller",
        "return fablex.contracts.ask('contract.economy.tax', { region = 'bowerstone' })",
    )
    .as_f64()
    .unwrap();
    assert!((tax - 0.15).abs() < 1e-9, "got {tax}");

    // With strikes_to_suspend=1, max_suspensions=0, bad_provider is quarantined and detached.
    assert_eq!(
        host.mod_status("bad_provider"),
        Some(ModVmStatus::Quarantined)
    );
    let remaining: Vec<String> = host
        .interop()
        .list_contracts()
        .into_iter()
        .find(|c| c.name == "contract.economy.tax")
        .unwrap()
        .providers;
    assert!(!remaining.contains(&"bad_provider".to_owned()));

    assert_eq!(
        eval(
            &host,
            "caller",
            "return fablex.contracts.ask('mod_a:all_ok', nil, 'all')"
        ),
        json!(false)
    );
    assert_eq!(
        eval(
            &host,
            "caller",
            "return fablex.contracts.ask('mod_a:min_cost', nil, 'min')"
        ),
        json!(8.0)
    );
    assert_eq!(
        eval(
            &host,
            "caller",
            "return fablex.contracts.ask('mod_a:max_cap', nil, 'max')"
        ),
        json!(120.0)
    );
    assert_eq!(
        eval(
            &host,
            "caller",
            "return fablex.contracts.ask('mod_a:first_hint', nil, 'first')"
        ),
        json!("oakvale")
    );
    assert_eq!(
        eval(
            &host,
            "caller",
            "return fablex.contracts.ask('contract.crime.witness', { act = 'assault', position = {0,0,0} })"
        ),
        json!(["101", "102", "205"])
    );
    assert_eq!(
        eval(
            &host,
            "caller",
            "return fablex.contracts.ask('mod_b:pure_check', nil, 'first')"
        ),
        json!("refused:pure_phase")
    );
}

#[test]
fn f74_draft_contract_spec_files_exist_and_match_builtin_registry() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (name, expected_gather) in BUILTIN_CONTRACTS {
        let path = root.join("contracts").join(format!("{name}.json"));
        let raw = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("missing draft contract spec {}: {e}", path.display()));
        let parsed: JsonValue = serde_json::from_str(&raw).expect("valid contract spec JSON");
        assert_eq!(parsed["schema"], "fablex.contract-spec/1");
        assert_eq!(parsed["name"], *name);
        assert_eq!(parsed["gather"], expected_gather.as_str());
    }
}

#[test]
fn f75_all_eight_actuators_work_against_mock_and_capabilities_reflect_live_state() {
    let bridge = Arc::new(
        MockEngineBridge::new()
            .with_all_mock_domains()
            .with_mock_actuators()
            .with_cosave_isolation(),
    );
    let host = ScriptHost::new(ScriptHostOptions {
        engine_bridge: Arc::clone(&bridge) as Arc<dyn EngineBridge>,
        ..Default::default()
    });
    let toasts = Arc::new(Mutex::new(Vec::<(String, String, String)>::new()));
    {
        let sink = Arc::clone(&toasts);
        host.set_toast_sink(Some(Arc::new(move |m, t, msg| {
            sink.lock()
                .unwrap()
                .push((m.to_owned(), t.to_owned(), msg.to_owned()));
        })));
    }
    host.load_inline_mod("hero_mod", "scripts/main.lua", "", None, None)
        .unwrap();

    // Verify capability list shows every actuator capability live on this mock bridge.
    for kind in ActuatorKind::ALL {
        let cap = kind.capability_name();
        assert_eq!(
            eval(&host, "hero_mod", &format!("return fablex.has('{cap}')")),
            json!(true),
            "capability '{cap}' should be live"
        );
    }

    // 1. AdjustGold (vanilla_state)
    let out = eval(
        &host,
        "hero_mod",
        "return fablex.act.adjust_gold(50, 'hero_mod:quest')",
    );
    assert_eq!(out["status"], "accepted");
    assert_eq!(out["persistence"], "vanilla_state");
    assert_eq!(out["result"]["applied"], 50);

    // 2. SpawnItem (vanilla_state for fable:*, mod_state for mod items)
    let out = eval(
        &host,
        "hero_mod",
        "return fablex.act.spawn_item('fable:health_potion', 3)",
    );
    assert_eq!(out["status"], "accepted");
    assert_eq!(out["persistence"], "vanilla_state");
    assert_eq!(out["result"]["total"], 3);

    // 3. ModifyStat (vanilla_state)
    let out = eval(
        &host,
        "hero_mod",
        "return fablex.act.modify_stat('fable:strength', 22.5)",
    );
    assert_eq!(out["status"], "accepted");
    assert_eq!(out["persistence"], "vanilla_state");

    // 4. SetNpcAttitude (vanilla_state)
    let out = eval(
        &host,
        "hero_mod",
        "return fablex.act.set_npc_attitude('fable:blacksmith', 40)",
    );
    assert_eq!(out["status"], "accepted");
    assert_eq!(out["persistence"], "vanilla_state");
    assert_eq!(
        bridge.mock_npc_attitudes().get("fable:blacksmith"),
        Some(&40.0)
    );

    // 5. ShowToast (ephemeral -> routed to toast sink)
    let out = eval(
        &host,
        "hero_mod",
        "return fablex.act.show_toast('Saved the village', 'Hero')",
    );
    assert_eq!(out["status"], "accepted");
    assert_eq!(out["persistence"], "ephemeral");
    assert_eq!(
        toasts.lock().unwrap().as_slice(),
        &[(
            "hero_mod".to_owned(),
            "Hero".to_owned(),
            "Saved the village".to_owned()
        )]
    );

    // 6. PlayStockEmote (ephemeral)
    let out = eval(
        &host,
        "hero_mod",
        "return fablex.act.play_stock_emote('hero', 'fable:emote_cheer')",
    );
    assert_eq!(out["status"], "accepted");
    assert_eq!(out["persistence"], "ephemeral");
    assert_eq!(bridge.mock_emotes_played().len(), 1);

    // 7a. SetWorldFlag mod-owned (<mod_id>:<flag> -> co-save, mod_state)
    let out = eval(
        &host,
        "hero_mod",
        "return fablex.act.set_world_flag('hero_mod:bell_rung', true)",
    );
    assert_eq!(out["status"], "accepted");
    assert_eq!(out["persistence"], "mod_state");
    {
        let store = host.cosave().lock().unwrap();
        let bytes = store
            .scoped("hero_mod")
            .unwrap()
            .get(&format!("{MOD_WORLD_FLAG_PREFIX}bell_rung"))
            .unwrap()
            .expect("mod world flag stored in co-save");
        assert_eq!(
            serde_json::from_slice::<JsonValue>(bytes).unwrap(),
            json!(true)
        );
    }
    let out = eval(
        &host,
        "hero_mod",
        "fablex.act.set_world_flag('hero_mod:act1/gate', 'open')
         fablex.act.set_world_flag('hero_mod:act1_gate', 2)
         fablex.cosave.set('own', 1)
         return {
             fablex.act.get_world_flag('hero_mod:bell_rung'),
             fablex.act.get_world_flag('hero_mod:act1/gate'),
             fablex.act.get_world_flag('hero_mod:act1_gate'),
             fablex.act.get_world_flag('hero_mod:never_set') == nil,
             fablex.cosave.list_keys(),
         }",
    );
    assert_eq!(out, json!([true, "open", 2, true, ["own"]]));
    for (flag, why) in [
        ("other_mod:bell_rung", "belongs to another mod"),
        ("fable:oakvale_safe", "belongs to the game"),
        ("bell_rung", "missing ':'"),
    ] {
        let out = eval(
            &host,
            "hero_mod",
            &format!(
                "local ok, err = pcall(fablex.act.get_world_flag, '{flag}')
                 return {{ ok, tostring(err) }}"
            ),
        );
        assert_eq!(out[0], false, "{flag}");
        assert!(out[1].as_str().unwrap().contains(why), "{out}");
    }

    // 7b. SetWorldFlag vanilla (fable:<flag> -> vanilla_state)
    let out = eval(
        &host,
        "hero_mod",
        "return fablex.act.set_world_flag('fable:oakvale_safe', 1)",
    );
    assert_eq!(out["status"], "accepted");
    assert_eq!(out["persistence"], "vanilla_state");
    assert_eq!(
        bridge.mock_vanilla_flags().get("fable:oakvale_safe"),
        Some(&json!(1))
    );

    // 8. RegisterInteractPrompt (ephemeral)
    let out = eval(
        &host,
        "hero_mod",
        "return fablex.act.register_interact_prompt('fable:well_01', 'Drink')",
    );
    assert_eq!(out["status"], "accepted");
    assert_eq!(out["persistence"], "ephemeral");
    assert_eq!(
        bridge.mock_interact_prompts().get("fable:well_01"),
        Some(&("hero_mod".to_owned(), "Drink".to_owned()))
    );
}

#[test]
fn f75_unavailable_costs_no_strike_and_pure_phase_or_suspended_refuses() {
    // Bare bridge: no gameplay/engine actuators, only core ShowToast & mod SetWorldFlag are live.
    let bridge = Arc::new(MockEngineBridge::new());
    let host = ScriptHost::new(ScriptHostOptions {
        engine_bridge: bridge as Arc<dyn EngineBridge>,
        ..Default::default()
    });
    host.set_supervisor_policy(SupervisorPolicy {
        window_frames: 600,
        strikes_to_suspend: 2,
        suspend_frames: 100,
        max_suspensions: 1,
        forgive_frames: 600,
    });
    host.load_inline_mod(
        "probe_mod",
        "scripts/main.lua",
        r#"
            PURE_OUTCOME = nil
            fablex.pipeline("economy.price"):add(function()
                PURE_OUTCOME = fablex.act.show_toast("not allowed in pure phase")
                return 0
            end)
        "#,
        None,
        None,
    )
    .unwrap();

    // Calling unavailable engine-backed actuator 5 times must NOT strike or suspend the mod.
    for _ in 0..5 {
        let out = eval(&host, "probe_mod", "return fablex.act.adjust_gold(10)");
        assert_eq!(out["status"], "unavailable");
    }
    assert_eq!(host.mod_status("probe_mod"), Some(ModVmStatus::Active));

    // Core actuators still work even on a bare bridge.
    let toast = host.actuate("probe_mod", "ShowToast", &json!({ "message": "ok" }));
    assert_eq!(toast.status, ActuatorStatus::Accepted);
    assert_eq!(toast.persistence, PersistenceClass::Ephemeral);

    let flag = host.actuate(
        "probe_mod",
        "SetWorldFlag",
        &json!({ "flag": "probe_mod:visited", "value": true }),
    );
    assert_eq!(flag.status, ActuatorStatus::Accepted);
    assert_eq!(flag.persistence, PersistenceClass::ModState);

    // Pure pipeline phase refuses actuators with `pure_phase`.
    let _ = host.evaluate_pipeline("economy.price", 100.0, &HookContext::new(HookPoint::Tick));
    let pure_outcome = eval(&host, "probe_mod", "return PURE_OUTCOME");
    assert_eq!(pure_outcome["status"], "refused");
    assert_eq!(pure_outcome["reason"], "pure_phase");

    // Cross-mod world flag prefix is refused as isolation.
    let bad_flag = host.actuate(
        "probe_mod",
        "SetWorldFlag",
        &json!({ "flag": "other_mod:stolen", "value": true }),
    );
    assert_eq!(bad_flag.status, ActuatorStatus::Refused);
    assert_eq!(bad_flag.reason, Some(ActuatorRefusalReason::Isolation));

    // Triggering 2 Lua errors in ticks suspends `probe_mod`; actuators must refuse as `suspended`.
    host.load_inline_mod(
        "faulty_mod",
        "scripts/main.lua",
        r#"function on_tick() error("crash") end"#,
        None,
        None,
    )
    .unwrap();
    host.run_frame(1.0 / 60.0);
    host.run_frame(1.0 / 60.0);
    let susp = host.actuate("faulty_mod", "ShowToast", &json!({ "message": "blocked" }));
    assert_eq!(susp.status, ActuatorStatus::Refused);
    assert_eq!(susp.reason, Some(ActuatorRefusalReason::Suspended));
}

/// Handlers that only compute an answer cannot change the game through any other call either.
#[test]
fn a_pure_phase_refuses_every_call_that_changes_something() {
    let host = ScriptHost::with_mock_bridge();
    host.load_inline_mod(
        "pure_mod",
        "scripts/main.lua",
        r#"
            REFUSED = {}
            local calls = {
                write_field = function() fablex.addr.write_field(1, "character.health", 1) end,
                morph_set = function() fablex.morphs.set("7", "pure_mod:tall", 1) end,
                morph_clear = function() fablex.morphs.clear("7") end,
                body_assign = function() fablex.bodies.assign("7", "pure_mod:big") end,
                body_clear = function() fablex.bodies.clear("7") end,
                lease = function() fablex.leases.acquire{ kind = "camera" } end,
                emit = function() fablex.events.emit("pure_mod.x", {}) end,
                cosave = function() fablex.cosave.set("x", 1) end,
            }
            fablex.pipeline("economy.price"):add(function()
                for name, call in pairs(calls) do
                    local ok, e = pcall(call)
                    REFUSED[name] = not ok and tostring(e):find("pure pipeline phase", 1, true) ~= nil
                end
                return 0
            end)
        "#,
        None,
        None,
    )
    .unwrap();
    let _ = host.evaluate_pipeline("economy.price", 1.0, &HookContext::new(HookPoint::Tick));
    assert_eq!(
        eval(&host, "pure_mod", "return REFUSED"),
        json!({
            "write_field": true, "morph_set": true, "morph_clear": true, "body_assign": true,
            "body_clear": true, "lease": true, "emit": true, "cosave": true
        })
    );
}
