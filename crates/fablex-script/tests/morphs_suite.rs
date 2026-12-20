//! Morph channels on the mock: declared channels, per-mod composition, smooth transitions,
//! the apply budget, per-actor saves, body package shape defaults and `actor explain`.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fablex_abi::{FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR};
use fablex_bridge_api::{
    ActorHandle, CapabilitySet, EngineBridge, MockActorSpec, MockEngineBridge,
};
use fablex_scene::{ModManifest, ResolvedMod};
use fablex_script::{FrameSettings, ScriptHost, ScriptHostOptions};
use fablex_sdk::CoSaveStore;
use serde_json::{json, Value};

fn write_mod(dir: &Path, mod_id: &str, lua: Option<&str>, files: &[(&str, &str)]) -> ResolvedMod {
    let mod_dir = dir.join(mod_id);
    std::fs::create_dir_all(&mod_dir).unwrap();
    if let Some(lua) = lua {
        std::fs::create_dir_all(mod_dir.join("scripts")).unwrap();
        std::fs::write(mod_dir.join("scripts/main.lua"), lua).unwrap();
    }
    for (rel, body) in files {
        let p = mod_dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }
    let manifest = json!({
        "schema_version": 1,
        "mod_id": mod_id,
        "name": mod_id,
        "version": "1.0.0",
        "abi_version": format!("{FABLEX_ABI_MAJOR}.{FABLEX_ABI_MINOR}"),
    });
    let manifest = ModManifest::from_json_value(manifest, Some(mod_id), None).unwrap();
    ResolvedMod {
        mod_id: mod_id.to_owned(),
        priority: 0,
        manifest,
        mod_dir: Some(mod_dir),
        real_path: None,
        source_mod_name: None,
    }
}

struct World {
    bridge: Arc<MockEngineBridge>,
    host: Arc<ScriptHost>,
    cosave: Arc<Mutex<CoSaveStore>>,
}

impl World {
    fn new() -> Self {
        Self::with_bridge(
            MockEngineBridge::new()
                .with_all_mock_domains()
                .with_mock_actors(),
        )
    }

    fn with_bridge(bridge: MockEngineBridge) -> Self {
        let bridge = Arc::new(bridge);
        let cosave = Arc::new(Mutex::new(CoSaveStore::new()));
        cosave.lock().unwrap().set_character_seed(7);
        let host = Arc::new(ScriptHost::new(ScriptHostOptions {
            engine_bridge: Arc::clone(&bridge) as Arc<dyn EngineBridge>,
            cosave: Arc::clone(&cosave),
            ..Default::default()
        }));
        host.set_frame_settings(FrameSettings {
            budget: Duration::from_secs(10),
            slow_mod: Duration::from_secs(10),
            throttle_slow_mods: false,
        });
        Self {
            bridge,
            host,
            cosave,
        }
    }

    fn actors(&self) -> &fablex_bridge_api::MockActorWorld {
        self.bridge.mock_actors().unwrap()
    }

    fn frame(&self, dt: f32) {
        self.host.run_frame(dt);
    }

    fn eval(&self, mod_id: &str, code: &str) -> Value {
        self.host.eval_json_in_mod(mod_id, "test", code).unwrap()
    }

    fn weight(&self, h: ActorHandle, channel: &str) -> Option<f32> {
        self.actors().morph_weights(h).get(channel).copied()
    }
}

const CHANNELS: &str = r#"{
  "channels": [
    { "id": "shapes:muscle", "description": "Arm, chest and back muscle" },
    { "id": "shapes:weight", "min": -1, "max": 1, "description": "Thin to heavy" }
  ]
}"#;

const BODIES: &str = r#"{
  "families": [{ "id": "shapes:standard" }],
  "packages": [
    { "id": "shapes:stocky", "family": "shapes:standard", "mesh": "m/stocky.modelbin",
      "shape_defaults": { "shapes:weight": 0.25 } }
  ]
}"#;

fn mods(dir: &Path) -> Vec<ResolvedMod> {
    vec![
        write_mod(
            dir,
            "shapes",
            None,
            &[
                ("character/morphs.json", CHANNELS),
                ("character/bodies.json", BODIES),
                ("m/stocky.modelbin", "mesh"),
            ],
        ),
        write_mod(dir, "gym", Some("-- strength mod\n"), &[]),
        write_mod(dir, "potions", Some("-- potion mod\n"), &[]),
    ]
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-4
}

#[test]
fn two_mods_compose_and_the_engine_gets_the_clamped_sum() {
    let tmp = tempfile::tempdir().unwrap();
    let w = World::new();
    w.host.load_resolved_mods(&mods(tmp.path()), None);
    let hero = w.actors().spawn_player(MockActorSpec::template("hero"));
    w.frame(0.016);

    let s = w.eval(
        "gym",
        &format!(
            "return fablex.morphs.set({}, 'shapes:muscle', 0.6)",
            hero.to_raw()
        ),
    );
    assert_eq!(s, json!("applied"));
    w.eval(
        "potions",
        &format!(
            "return fablex.morphs.set({}, 'shapes:muscle', 0.7, {{ save = false }})",
            hero.to_raw()
        ),
    );
    w.frame(0.016);
    assert_eq!(w.weight(hero, "shapes:muscle"), Some(1.0));
    // Each mod reads back its own value; value() is the composed one.
    let v = w.eval(
        "gym",
        &format!(
            "return {{ fablex.morphs.get({h}, 'shapes:muscle'), fablex.morphs.value({h}, 'shapes:muscle') }}",
            h = hero.to_raw()
        ),
    );
    assert!(
        near(v[0].as_f64().unwrap(), 0.6) && near(v[1].as_f64().unwrap(), 1.0),
        "{v}"
    );

    let explain = w.host.actor_explain(hero).unwrap();
    let m = &explain["morphs"]["shapes:muscle"];
    assert_eq!(m["clamped"], true);
    assert_eq!(m["contributions"].as_array().unwrap().len(), 2);
    let mut console = fablex_script::Console::new(Arc::clone(&w.host));
    console.submit(&format!("actor explain {}", hero.to_raw()));
    let text: String = console
        .view()
        .lines
        .into_iter()
        .map(|l| l.text + "\n")
        .collect();
    assert!(
        text.contains("morph: shapes:muscle = 1.000 from gym 0.600, potions 0.700 [clamped]"),
        "{text}"
    );

    // Clearing one mod lowers the total; clearing both sends the default back.
    assert_eq!(
        w.eval(
            "potions",
            &format!("return fablex.morphs.clear({})", hero.to_raw())
        ),
        json!(true)
    );
    w.frame(0.016);
    assert!(near(
        f64::from(w.weight(hero, "shapes:muscle").unwrap()),
        0.6
    ));
    w.eval(
        "gym",
        &format!(
            "return fablex.morphs.clear({}, 'shapes:muscle')",
            hero.to_raw()
        ),
    );
    w.frame(0.016);
    assert_eq!(w.weight(hero, "shapes:muscle"), Some(0.0));
}

#[test]
fn transitions_are_smooth_and_sent_in_small_steps() {
    let tmp = tempfile::tempdir().unwrap();
    let w = World::new();
    w.host.load_resolved_mods(&mods(tmp.path()), None);
    let hero = w.actors().spawn_player(MockActorSpec::template("hero"));
    w.frame(0.016);
    w.eval(
        "gym",
        &format!(
            "return fablex.morphs.set({}, 'shapes:muscle', 1, {{ over = 2, curve = 'linear' }})",
            hero.to_raw()
        ),
    );
    let mut seen = Vec::new();
    for _ in 0..10 {
        w.frame(0.25);
        seen.push(w.weight(hero, "shapes:muscle").unwrap_or(0.0));
    }
    // Rises step by step (never jumps to the end), ends exactly at 1.
    assert!(seen.windows(2).all(|p| p[1] >= p[0]), "{seen:?}");
    assert!(near(f64::from(seen[0]), 0.125), "{seen:?}");
    assert!(near(f64::from(seen[3]), 0.5), "{seen:?}");
    assert_eq!(*seen.last().unwrap(), 1.0);
    // Retarget midway from wherever it is.
    w.eval(
        "gym",
        &format!(
            "return fablex.morphs.set({}, 'shapes:muscle', 0, {{ over = 1 }})",
            hero.to_raw()
        ),
    );
    w.frame(0.0);
    assert_eq!(w.weight(hero, "shapes:muscle"), Some(1.0));
    w.frame(0.5);
    assert!(near(
        f64::from(w.weight(hero, "shapes:muscle").unwrap()),
        0.5
    ));
    // A settled actor costs nothing per frame.
    w.frame(1.0);
    let calls = w.actors().morph_calls();
    w.frame(0.016);
    w.frame(0.016);
    assert_eq!(w.actors().morph_calls(), calls);
}

#[test]
fn per_frame_budget_spreads_many_actors_over_frames() {
    let tmp = tempfile::tempdir().unwrap();
    let w = World::new();
    w.host.load_resolved_mods(&mods(tmp.path()), None);
    w.host.morphs().set_actors_per_frame(10);
    let crowd: Vec<ActorHandle> = (0..35)
        .map(|_| w.actors().spawn(MockActorSpec::template("villager")))
        .collect();
    w.frame(0.016);
    for h in &crowd {
        w.eval(
            "gym",
            &format!(
                "return fablex.morphs.set({}, 'shapes:weight', -0.5)",
                h.to_raw()
            ),
        );
    }
    let done = |w: &World| {
        crowd
            .iter()
            .filter(|h| w.weight(**h, "shapes:weight").is_some())
            .count()
    };
    w.frame(0.016);
    assert_eq!(done(&w), 10);
    w.frame(0.016);
    w.frame(0.016);
    w.frame(0.016);
    assert_eq!(done(&w), 35);
}

#[test]
fn values_survive_save_and_load_and_unsaved_ones_do_not() {
    let tmp = tempfile::tempdir().unwrap();
    let w = World::new();
    let all = mods(tmp.path());
    w.host.load_resolved_mods(&all, None);
    let npc = w
        .actors()
        .spawn(MockActorSpec::template("blacksmith").with_id(500));
    w.frame(0.016);
    w.eval(
        "gym",
        &format!(
            "return fablex.morphs.set({}, 'shapes:muscle', 0.8, {{ over = 30 }})",
            npc.to_raw()
        ),
    );
    w.eval(
        "potions",
        &format!(
            "return fablex.morphs.set({}, 'shapes:weight', 0.5, {{ save = false }})",
            npc.to_raw()
        ),
    );
    w.frame(1.0);

    let save = w.actors().save();
    let bytes = w.cosave.lock().unwrap().to_bytes().unwrap();
    *w.cosave.lock().unwrap() = CoSaveStore::from_bytes(&bytes).unwrap();
    w.host.reset_actor_state();
    w.actors().load_save(&save);
    w.frame(0.016);
    let npc = w.bridge.mock_actors().unwrap();
    let h =
        fablex_bridge_api::ActorWorld::handle_of(npc, fablex_bridge_api::PersistentActorId(500))
            .unwrap();
    // The saved target shows at once (the transition is not saved); the unsaved write is gone.
    assert_eq!(w.weight(h, "shapes:muscle"), Some(0.8));
    assert_eq!(w.weight(h, "shapes:weight"), None);
}

#[test]
fn writes_to_unloaded_actors_apply_at_model_ready() {
    let tmp = tempfile::tempdir().unwrap();
    let w = World::new();
    w.host.load_resolved_mods(&mods(tmp.path()), None);
    let status = w.eval(
        "gym",
        "return fablex.morphs.set('900', 'shapes:muscle', 0.4)",
    );
    assert_eq!(status, json!("pending"));
    w.frame(0.016);
    let h = w
        .actors()
        .spawn(MockActorSpec::template("traveller").with_id(900));
    w.frame(0.016);
    assert!(near(f64::from(w.weight(h, "shapes:muscle").unwrap()), 0.4));
    // A model rebuild resets the engine copy; the core sends the values again.
    w.actors().rebuild_model(h);
    assert_eq!(w.weight(h, "shapes:muscle"), None);
    w.frame(0.016);
    assert!(near(f64::from(w.weight(h, "shapes:muscle").unwrap()), 0.4));
}

#[test]
fn body_package_shape_defaults_add_to_mod_values() {
    let tmp = tempfile::tempdir().unwrap();
    let w = World::new();
    let mut all = mods(tmp.path());
    all.push(write_mod(
        tmp.path(),
        "dresser",
        Some("function assign(a, p) return fablex.bodies.assign(a, p) end\n"),
        &[],
    ));
    w.host.load_resolved_mods(&all, None);
    let h = w.actors().spawn(MockActorSpec::template("miller"));
    w.frame(0.016);
    w.eval(
        "gym",
        &format!(
            "return fablex.morphs.set({}, 'shapes:weight', 0.5)",
            h.to_raw()
        ),
    );
    w.frame(0.016);
    assert_eq!(w.weight(h, "shapes:weight"), Some(0.5));
    assert_eq!(
        w.eval(
            "dresser",
            &format!("return assign({}, 'shapes:stocky')", h.to_raw())
        ),
        json!("applied")
    );
    w.frame(0.016);
    assert!(near(f64::from(w.weight(h, "shapes:weight").unwrap()), 0.75));
    let explain = w.host.actor_explain(h).unwrap();
    assert_eq!(
        explain["morphs"]["shapes:weight"]["body"]["package"],
        "shapes:stocky"
    );
}

#[test]
fn disabled_save_returns_lua_refusals_without_changing_actor_data() {
    let tmp = tempfile::tempdir().unwrap();
    let w = World::new();
    w.host.load_resolved_mods(&mods(tmp.path()), None);
    w.actors()
        .spawn(MockActorSpec::template("miller").with_id(500));
    w.frame(0.016);
    w.eval(
        "gym",
        "return assert(fablex.morphs.set('500', 'shapes:muscle', 0.5))",
    );
    assert_eq!(
        w.eval("gym", "return fablex.bodies.assign('500', 'shapes:stocky')"),
        json!("applied")
    );
    w.host.set_save_disabled_mods(["gym".to_owned()].into());
    let before = w.cosave.lock().unwrap().to_bytes().unwrap();
    let result = w.eval(
        "gym",
        r#"
        local actor, m = "500", fablex.morphs
        local function refused(expected, status, reason)
            assert(status == nil and string.find(reason, expected, 1, true), reason)
        end
        refused("over", m.set(actor, "missing:channel", 1, { over = -1 }))
        refused("FX-E602", m.set(actor, "missing:channel", 1))
        refused("FX-E602", m.clear(actor, "missing:channel"))
        local denied = "disabled for this save"
        refused(denied, m.set(actor, "shapes:muscle", 1))
        refused(denied, m.clear(actor, "shapes:muscle"))
        refused(denied, m.clear(actor))
        refused(denied, fablex.bodies.assign(actor, "shapes:stocky"))
        assert(fablex.bodies.clear(actor) == false)
        assert(fablex.bodies.get(actor).package == "shapes:stocky")
        assert(m.set(actor, "shapes:weight", 0.25, { save = false }))
        return m.get(actor, "shapes:muscle")
    "#,
    );
    assert_eq!(result, json!(0.5));
    assert_eq!(w.cosave.lock().unwrap().to_bytes().unwrap(), before);
}

#[test]
fn refusals_and_bad_options() {
    let tmp = tempfile::tempdir().unwrap();
    let w = World::new();
    w.host.load_resolved_mods(&mods(tmp.path()), None);
    let h = w.actors().spawn(MockActorSpec::template("miller"));
    w.frame(0.016);
    let v = w.eval(
        "gym",
        &format!(
            "local _, e = fablex.morphs.set({}, 'nobody:thing', 1) return e",
            h.to_raw()
        ),
    );
    assert!(v.as_str().unwrap().starts_with("FX-E602"), "{v}");
    let v = w.eval(
        "gym",
        &format!(
            "local _, e = fablex.morphs.set({}, 'shapes:muscle', 1, {{ over = -2 }}) return e",
            h.to_raw()
        ),
    );
    assert!(v.as_str().unwrap().contains("over"), "{v}");
    let e = w.eval(
        "gym",
        &format!(
            "local ok, e = pcall(fablex.morphs.set, {}, 'shapes:muscle', 1, {{ speed = 2 }}) return tostring(e)",
            h.to_raw()
        ),
    );
    assert!(e.as_str().unwrap().contains("unknown option"), "{e}");
    let channels = w.eval("gym", "return fablex.morphs.channels()");
    assert_eq!(channels.as_array().unwrap().len(), 2);
    assert_eq!(channels[0]["id"], "shapes:muscle");
}

#[test]
fn without_the_engine_side_values_are_kept_and_saved_but_not_sent() {
    let tmp = tempfile::tempdir().unwrap();
    let bridge = MockEngineBridge::new()
        .with_all_mock_domains()
        .with_mock_actors();
    let mut caps: CapabilitySet = bridge.capabilities();
    caps.remove("morphs.apply");
    bridge.set_capabilities(caps);
    let w = World::with_bridge(bridge);
    w.host.load_resolved_mods(&mods(tmp.path()), None);
    let h = w
        .actors()
        .spawn(MockActorSpec::template("miller").with_id(77));
    w.frame(0.016);
    let v = w.eval(
        "gym",
        &format!(
            "return {{ fablex.morphs.set({}, 'shapes:muscle', 0.3), fablex.has('morphs.apply') }}",
            h.to_raw()
        ),
    );
    assert_eq!(v, json!(["not_applied_yet", false]));
    w.frame(0.016);
    assert_eq!(w.actors().morph_calls(), 0);
    assert!(w
        .cosave
        .lock()
        .unwrap()
        .scoped("gym")
        .unwrap()
        .actor(77)
        .unwrap()
        .get("fablex.morphs")
        .unwrap()
        .is_some());
}

#[test]
fn excluded_actors_are_left_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let all = mods(tmp.path());
    std::fs::create_dir_all(tmp.path().join("_user")).unwrap();
    std::fs::write(
        tmp.path().join("_user/character_exclusions.json"),
        r#"{ "templates": ["guard"] }"#,
    )
    .unwrap();
    let w = World::new();
    w.host.load_resolved_mods(&all, None);
    let guard = w
        .actors()
        .spawn(MockActorSpec::template("guard").with_id(31));
    w.frame(0.016);
    let e = w.eval(
        "gym",
        &format!(
            "local _, e = fablex.morphs.set({}, 'shapes:muscle', 1) return e",
            guard.to_raw()
        ),
    );
    assert!(e.as_str().unwrap().starts_with("FX-I613"), "{e}");
    // A value written before an excluded actor ever loaded never reaches it either.
    assert_eq!(
        w.eval("gym", "return fablex.morphs.set('32', 'shapes:muscle', 1)"),
        json!("pending")
    );
    let other = w
        .actors()
        .spawn(MockActorSpec::template("guard").with_id(32));
    w.frame(0.016);
    w.frame(0.016);
    assert_eq!(w.weight(other, "shapes:muscle"), None);
    assert_eq!(w.weight(guard, "shapes:muscle"), None);
}
