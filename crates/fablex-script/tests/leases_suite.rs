//! Actor control leases from Lua: refusals that name the holder, `<close>`, priority
//! preemption, automatic release (quarantine, unload, hot reload, save load, despawn), and
//! the mock effects (paused AI, hidden equipment).

use std::sync::Arc;
use std::time::Duration;

use fablex_bridge_api::{
    EngineBridge, MockActorSpec, MockEngineBridge, MockLeaseEffects, PersistentActorId,
    CAPABILITY_LEASE_AI_PAUSE, CAPABILITY_LEASE_EQUIPMENT_HIDE,
};
use fablex_script::{FrameSettings, ScriptHost, ScriptHostOptions};
use serde_json::{json, Value};

struct World {
    bridge: Arc<MockEngineBridge>,
    host: Arc<ScriptHost>,
    fx: Arc<MockLeaseEffects>,
}

impl World {
    fn new(effects_live: bool) -> Self {
        let mut bridge = MockEngineBridge::new().with_mock_actors();
        if effects_live {
            let mut caps = bridge.capabilities();
            caps.insert(CAPABILITY_LEASE_AI_PAUSE);
            caps.insert(CAPABILITY_LEASE_EQUIPMENT_HIDE);
            bridge.set_capabilities(caps);
        }
        bridge = bridge.with_all_mock_domains();
        let bridge = Arc::new(bridge);
        let host = Arc::new(ScriptHost::new(ScriptHostOptions {
            engine_bridge: Arc::clone(&bridge) as Arc<dyn EngineBridge>,
            ..Default::default()
        }));
        host.set_frame_settings(FrameSettings {
            budget: Duration::from_secs(10),
            slow_mod: Duration::from_secs(10),
            throttle_slow_mods: false,
        });
        let fx = Arc::new(MockLeaseEffects::new());
        host.leases().set_effects(Some(fx.clone()));
        Self { bridge, host, fx }
    }

    fn load(&self, mod_id: &str, src: &str) {
        self.host
            .load_inline_mod(mod_id, "main.lua", src, None, None)
            .unwrap();
    }

    fn eval(&self, mod_id: &str, code: &str) -> Value {
        self.host.eval_json_in_mod(mod_id, "test", code).unwrap()
    }
}

#[test]
fn refusal_names_the_holder_and_release_frees_it() {
    let w = World::new(false);
    w.load("mod_a", "lease = nil");
    w.load("mod_b", "");
    let got = w.eval(
        "mod_a",
        r#"lease = fablex.leases.acquire{ kind = "actor_control", actor = "42", tag = "dancing" }
           return { token = lease.token, kind = lease.kind, actor = lease.actor, held = lease:held() }"#,
    );
    assert_eq!(
        got,
        json!({"token": 1, "kind": "actor_control", "actor": "42", "held": true})
    );
    let refused = w.eval(
        "mod_b",
        r#"local l, err = fablex.leases.acquire{ kind = "actor_control", actor = "42" }
           return { got = l ~= nil, reason = err.reason, holder = err.holder, tag = err.tag,
                    message = err.message }"#,
    );
    assert_eq!(refused["got"], false);
    assert_eq!(refused["reason"], "held");
    assert_eq!(refused["holder"], "mod_a");
    assert_eq!(refused["tag"], "dancing");
    assert!(refused["message"]
        .as_str()
        .unwrap()
        .contains("held by 'mod_a' (dancing)"));

    let info = w.eval(
        "mod_b",
        r#"return fablex.leases.check("actor_control", "42")"#,
    );
    assert_eq!(info["holder"], "mod_a");
    assert_eq!(info["mine"], false);
    assert_eq!(info["priority"], "normal");

    // Releasing someone else's token is an error; one's own works once.
    let err = w.eval(
        "mod_b",
        "local ok, e = pcall(fablex.leases.release, 1) return tostring(e)",
    );
    assert!(
        err.as_str().unwrap().contains("belongs to mod 'mod_a'"),
        "{err}"
    );
    assert_eq!(
        w.eval(
            "mod_a",
            "return { lease:release(), lease:release(), lease:held() }"
        ),
        json!([true, false, false])
    );
    assert_eq!(
        w.eval(
            "mod_b",
            r#"return fablex.leases.acquire{ kind = "actor_control", actor = "42" } ~= nil"#
        ),
        json!(true)
    );
}

#[test]
fn close_releases_at_end_of_block() {
    let w = World::new(false);
    w.load("mod_a", "");
    let got = w.eval(
        "mod_a",
        r#"do
             local cam <close> = fablex.leases.acquire{ kind = "camera", tag = "photo mode" }
             inside = #fablex.leases.mine()
           end
           return { inside = inside, after = #fablex.leases.mine(),
                    free = fablex.leases.check("camera") == nil }"#,
    );
    assert_eq!(got, json!({"inside": 1, "after": 0, "free": true}));
}

#[test]
fn bad_requests_raise_and_kinds_are_namespaced() {
    let w = World::new(false);
    w.load("mod_a", "");
    w.load("mod_b", "");
    for (code, needle) in [
        (
            r#"fablex.leases.acquire{ kind = "actor_control" }"#,
            "needs an actor",
        ),
        (
            r#"fablex.leases.acquire{ kind = "camera", actor = "1" }"#,
            "world-wide",
        ),
        (
            r#"fablex.leases.acquire{ kind = "mod_a:ride", priority = "max" }"#,
            "priority",
        ),
        (
            r#"fablex.leases.acquire{ kind = "nope" }"#,
            "unknown lease kind",
        ),
        (
            r#"fablex.leases.acquire{ kind = "mod_a:ride", prioritty = "high" }"#,
            "unknown field 'prioritty' (use kind, actor, key, priority",
        ),
        (
            r#"fablex.leases.register_kind("mod_b:x")"#,
            "belongs to mod 'mod_b'",
        ),
    ] {
        let got = w.eval(
            "mod_a",
            &format!("local ok, e = pcall(function() {code} end) return {{ ok, tostring(e) }}"),
        );
        assert_eq!(got[0], false, "{code}");
        let text = got[1].as_str().unwrap();
        assert!(text.contains(needle), "{code}: {text}");
    }
    let available = r#"return { fablex.leases.available("camera"),
        fablex.leases.available("mod_a:ride"), fablex.leases.available("nope") }"#;
    assert_eq!(w.eval("mod_b", available), json!([true, false, false]));
    assert_eq!(
        w.eval("mod_a", r#"return fablex.leases.register_kind("ride")"#),
        json!("mod_a:ride")
    );
    assert_eq!(w.eval("mod_b", available), json!([true, true, false]));
    assert_eq!(
        w.eval(
            "mod_b",
            r#"local l = fablex.leases.acquire{ kind = "mod_a:ride", actor = "7", key = "saddle" }
               return l.key"#
        ),
        json!("saddle")
    );
}

#[test]
fn preemption_save_load_and_despawn_call_back_the_holder() {
    let w = World::new(false);
    let actors = w.bridge.mock_actors().unwrap();
    let npc = actors.spawn(MockActorSpec::template("guard").with_id(500));
    w.host.run_frame(0.016);
    w.load(
        "mod_a",
        r#"events = {}
           function take(tag)
             return fablex.leases.acquire{ kind = "actor_control", actor = "500", tag = tag,
               on_release = function(ev)
                 events[#events + 1] = { reason = ev.reason, by = ev.by, actor = ev.actor }
               end }
           end"#,
    );
    w.load("mod_b", "");
    // By handle (integer) resolves through the actor world to the same persistent ID.
    w.eval("mod_a", "take('chat') return true");
    let high = w.eval(
        "mod_b",
        &format!(
            r#"local l = fablex.leases.acquire{{ kind = "actor_control", actor = {}, priority = "high", tag = "scene" }}
               return l.actor"#,
            npc.to_raw()
        ),
    );
    assert_eq!(high, json!("500"));
    assert_eq!(
        w.eval("mod_a", "return events"),
        json!([{"reason": "preempted", "by": "mod_b", "actor": "500"}])
    );

    // Save load ends every lease; the holder hears about it.
    w.eval(
        "mod_b",
        "return fablex.leases.release(fablex.leases.mine()[1].token)",
    );
    w.eval("mod_a", "events = {} take('again') return true");
    w.host.reset_actor_state();
    assert_eq!(
        w.eval("mod_a", "return events[1].reason"),
        json!("save_load")
    );
    assert!(w.host.leases().all().is_empty());

    // The actor leaves the world: its leases go with it.
    w.eval("mod_a", "events = {} take('again') return true");
    actors.unload(npc);
    w.host.run_frame(0.016);
    assert_eq!(w.eval("mod_a", "return events[1].reason"), json!("despawn"));
    assert!(w.host.leases().all().is_empty());

    // Core takeover (cutscene, once recon finds it).
    w.eval("mod_a", "events = {} take('again') return true");
    w.host.leases().preempt_all("cutscene");
    assert_eq!(
        w.eval("mod_a", "return events[1].reason"),
        json!("takeover")
    );
}

#[test]
fn quarantine_unload_and_reload_release_without_calling_back() {
    let w = World::new(false);
    w.load(
        "mod_a",
        r#"called = false
           fablex.leases.acquire{ kind = "input", on_release = function() called = true end }
           function boom() error("bad mod") end"#,
    );
    assert_eq!(w.host.leases().all().len(), 1);
    let _ = w.host.call_global_in_mod("mod_a", "boom", &Value::Null);
    assert!(w.host.is_quarantined("mod_a"));
    assert!(w.host.leases().all().is_empty(), "quarantine releases");

    w.load("mod_c", r#"fablex.leases.acquire{ kind = "input" }"#);
    assert_eq!(w.host.leases().all().len(), 1);
    w.host.reload_mod("mod_c").unwrap();
    // The reloaded script took it again; the old VM's lease was released first.
    let all = w.host.leases().all();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].token.0, 3);
    w.host.unload_mod("mod_c");
    assert!(w.host.leases().all().is_empty(), "unload releases");
}

#[test]
fn effect_kinds_pause_ai_and_hide_equipment_and_always_undo() {
    // Off on this build: refused with a reason, nothing applied.
    let off = World::new(false);
    off.load("mod_a", "");
    assert_eq!(
        off.eval(
            "mod_a",
            r#"local l, err = fablex.leases.acquire{ kind = "ai_pause", actor = "9" }
               return { err.reason, err.capability, fablex.leases.available("ai_pause"),
                        fablex.has("leases.ai_pause") }"#
        ),
        json!(["unsupported", "leases.ai_pause", false, false])
    );

    let w = World::new(true);
    w.load(
        "mod_a",
        r#"pause = fablex.leases.acquire{ kind = "ai_pause", actor = "9", tag = "conversation" }
           helmet = fablex.leases.acquire{ kind = "equipment_hide", actor = "9", key = "head",
                                           intent = "cosmetic" }"#,
    );
    let id = PersistentActorId(9);
    assert!(w.fx.is_ai_paused(id));
    assert_eq!(
        w.fx.hidden_slots(id),
        vec![("head".to_owned(), fablex_bridge_api::HideIntent::Cosmetic)]
    );
    assert_eq!(
        w.eval("mod_a", r#"return fablex.has("leases.equipment_hide")"#),
        json!(true)
    );
    // Hiding without an intent is a bad request.
    let err = w.eval(
        "mod_a",
        r#"local ok, e = pcall(fablex.leases.acquire, { kind = "equipment_hide", actor = "9", key = "legs" })
           return tostring(e)"#,
    );
    assert!(err.as_str().unwrap().contains("intent"), "{err}");
    w.host.reload_mod("mod_a").unwrap();
    // reload re-ran the script: effects were undone, then applied again.
    assert!(w.fx.is_ai_paused(id));
    w.host.unload_mod("mod_a");
    assert!(!w.fx.is_ai_paused(id), "unload undoes the pause");
    assert!(
        w.fx.hidden_slots(id).is_empty(),
        "unload shows the slot again"
    );
}

#[test]
fn actor_explain_and_crash_decisions_show_lease_holders() {
    let w = World::new(true);
    let actors = w.bridge.mock_actors().unwrap();
    let npc = actors.spawn(MockActorSpec::template("guard").with_id(600));
    w.host.run_frame(0.016);
    w.load(
        "mod_a",
        &format!(
            r#"fablex.leases.acquire{{ kind = "equipment_hide", actor = {h}, key = "head",
                                       intent = "scene", tag = "kiss scene" }}"#,
            h = npc.to_raw()
        ),
    );
    let ex = w.host.actor_explain(npc).unwrap();
    assert_eq!(ex["leases"][0]["holder"], "mod_a");
    assert_eq!(ex["leases"][0]["kind"], "equipment_hide");
    assert_eq!(ex["leases"][0]["intent"], "scene");
    let lines = fablex_script::console::explain_lines(&ex);
    assert!(
        lines.iter().any(|l| l
            == "  lease: equipment_hide held by mod_a [head] (kiss scene), priority normal, intent scene"),
        "{lines:#?}"
    );
    let crash = w.host.character_decisions_json(8);
    let row = crash
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["leases"].is_array())
        .expect("actor with leases");
    assert_eq!(row["leases"][0]["tag"], "kiss scene");
    let (summary, more) = w.host.leases().summary(200);
    assert_eq!(more, 0);
    assert_eq!(
        summary,
        vec!["mod_a equipment_hide on actor 600 [head] (kiss scene)"]
    );
}
