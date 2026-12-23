//! Character data layer on the mock: actor events and filters, tags, body packages,
//! explicit assignments across save and load, conflicts and `actor explain`.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fablex_abi::{FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR};
use fablex_bridge_api::{
    ActorHandle, ActorWorld, AgeClass, EngineBridge, MockActorSpec, MockEngineBridge,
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
        let bridge = Arc::new(
            MockEngineBridge::new()
                .with_all_mock_domains()
                .with_mock_actors(),
        );
        let cosave = Arc::new(Mutex::new(CoSaveStore::new()));
        cosave.lock().unwrap().set_character_seed(42);
        let host = Arc::new(ScriptHost::new(ScriptHostOptions {
            engine_bridge: Arc::clone(&bridge) as Arc<dyn EngineBridge>,
            cosave: Arc::clone(&cosave),
            ..Default::default()
        }));
        // Debug builds on slow CI runners can use up the default frame budget and push
        // delivery to a later frame, or throttle a "slow" mod. These tests check what is
        // delivered, not timing, so give them room; the budget tests set their own.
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

    fn frame(&self) {
        self.host.run_frame(0.016);
    }

    fn eval(&self, mod_id: &str, code: &str) -> Value {
        self.host.eval_json_in_mod(mod_id, "test", code).unwrap()
    }

    fn body(&self, h: ActorHandle) -> Option<String> {
        self.actors()
            .body_override(h)
            .map(|v| v.as_str().to_owned())
    }

    fn logs_with(&self, needle: &str) -> Vec<String> {
        self.host
            .logs()
            .into_iter()
            .map(|l| l.message)
            .filter(|m| m.contains(needle))
            .collect()
    }
}

const FAMILY_MOD_BODIES: &str = r#"{
  "families": [{ "id": "basebody:standard", "bones": ["spine", "pelvis"], "uv_layout": "standard", "age_class": "adult" }],
  "packages": [
    { "id": "basebody:athletic", "family": "basebody:standard", "mesh": "bodies/athletic.modelbin" },
    { "id": "basebody:soft", "family": "basebody:standard", "mesh": "bodies/soft.modelbin" }
  ],
  "rules": [
    { "id": "guards", "when": { "tag": "basebody:guards" }, "pick": [{ "value": "basebody:athletic" }] },
    { "id": "everyone", "when": { "fact": { "species": "human" } }, "pick": [
      { "value": "basebody:athletic", "weight": 1 }, { "value": "basebody:soft", "weight": 1 } ] }
  ]
}"#;

const FAMILY_MOD_TAGS: &str = r#"{
  "define": [{ "tag": "basebody:guards", "description": "Town guards" }],
  "attach": [{ "tags": ["basebody:guards"], "templates": ["guard"] }]
}"#;

const OTHER_DIST_BODIES: &str = r#"{
  "packages": [{ "id": "otherdist:heavy", "family": "basebody:standard", "mesh": "m/heavy.modelbin" }],
  "rules": [{ "id": "guards", "when": { "template": "guard" }, "pick": [{ "value": "otherdist:heavy" }] }]
}"#;

fn base_mods(dir: &Path) -> Vec<ResolvedMod> {
    vec![
        write_mod(
            dir,
            "basebody",
            None,
            &[
                ("character/bodies.json", FAMILY_MOD_BODIES),
                ("character/tags.json", FAMILY_MOD_TAGS),
                ("bodies/athletic.modelbin", "mesh"),
                ("bodies/soft.modelbin", "mesh"),
            ],
        ),
        write_mod(
            dir,
            "framework",
            Some(
                r#"
                seen = {}
                fablex.events.on("actor.model_ready", { tags = { "basebody:guards" } }, function(ev)
                    seen[#seen + 1] = ev.template
                end)
                function assign(actor, pkg, opts) return fablex.bodies.assign(actor, pkg, opts) end
                "#,
            ),
            &[],
        ),
    ]
}

/// The epic's "done when": two packages distributed by rule, one actor overridden by `assign`,
/// the result survives save and load, a second distribution mod produces FX-W610, and
/// `actor explain` names the winner.
#[test]
fn epic_done_when_on_the_mock() {
    let tmp = tempfile::tempdir().unwrap();
    let w = World::new();
    let mut mods = base_mods(tmp.path());
    mods.push(write_mod(
        tmp.path(),
        "otherdist",
        None,
        &[
            ("character/bodies.json", OTHER_DIST_BODIES),
            ("m/heavy.modelbin", "mesh"),
        ],
    ));
    w.host.load_resolved_mods(&mods, None);

    // Static overlap: both mods target guards.
    let diags = w.host.diagnostics();
    assert!(
        diags
            .iter()
            .any(|d| d.code.as_str() == "FX-W610" && d.why.contains("otherdist:guards")),
        "{diags:#?}"
    );
    // Both packages are served under synthetic paths.
    let mounted: Vec<String> = w
        .bridge
        .mounted_overrides()
        .into_iter()
        .map(|m| m.vpath.as_str().to_owned())
        .collect();
    assert!(
        mounted.contains(&"FableExt/bodies/basebody/athletic/bodies/athletic.modelbin".to_owned())
    );

    // Distribution: 40 villagers get both packages, all by rule.
    let villagers: Vec<(u64, ActorHandle)> = (0..40u64)
        .map(|i| {
            let id = 100 + i;
            (
                id,
                w.actors().spawn(
                    MockActorSpec::template("villager")
                        .species("human")
                        .with_id(id),
                ),
            )
        })
        .collect();
    let guard = w
        .actors()
        .spawn(MockActorSpec::template("guard").species("human"));
    w.frame();
    let picks: std::collections::BTreeSet<String> =
        villagers.iter().filter_map(|(_, h)| w.body(*h)).collect();
    assert_eq!(picks.len(), 2, "{picks:?}");
    // The guard: otherdist's template rule is more specific than basebody's tag rule.
    assert_eq!(
        w.body(guard).as_deref(),
        Some("FableExt/bodies/otherdist/heavy/m/heavy.modelbin")
    );
    assert!(
        !w.logs_with("FX-W610").is_empty(),
        "runtime W610 for the guard"
    );
    // The filtered subscriber only saw the guard.
    assert_eq!(w.eval("framework", "return seen"), json!(["guard"]));

    // Explicit assignment wins over rules.
    let (target_id, target) = villagers[0];
    let status = w.eval(
        "framework",
        &format!("return assign({}, 'basebody:soft')", target.to_raw()),
    );
    assert_eq!(status, json!("applied"));
    let soft = Some("FableExt/bodies/basebody/soft/bodies/soft.modelbin".to_owned());
    assert_eq!(w.body(target), soft);
    let explain = w.host.actor_explain(target).unwrap();
    assert_eq!(explain["body"]["source"], "explicit");
    assert_eq!(explain["body"]["source_mod"], "framework");

    // Save and load: new handles, same bodies by persistent ID.
    let before: Vec<Option<String>> = villagers.iter().map(|(_, h)| w.body(*h)).collect();
    let save = w.actors().save();
    let bytes = w.cosave.lock().unwrap().to_bytes().unwrap();
    *w.cosave.lock().unwrap() = CoSaveStore::from_bytes(&bytes).unwrap();
    w.host.reset_actor_state();
    w.actors().load_save(&save);
    w.frame();
    let world: &dyn ActorWorld = w.actors();
    let after: Vec<Option<String>> = villagers
        .iter()
        .map(|(id, _)| {
            w.body(
                world
                    .handle_of(fablex_bridge_api::PersistentActorId(*id))
                    .unwrap(),
            )
        })
        .collect();
    assert_eq!(before, after);
    let new_target = world
        .handle_of(fablex_bridge_api::PersistentActorId(target_id))
        .unwrap();
    assert_ne!(new_target, target, "handles change across load");
    assert_eq!(
        w.body(new_target),
        soft,
        "explicit assignment survives save and load"
    );
}

#[test]
fn rule_picks_survive_save_and_load_by_persistent_id() {
    let tmp = tempfile::tempdir().unwrap();
    let w = World::new();
    w.host.load_resolved_mods(&base_mods(tmp.path()), None);
    let ids: Vec<_> = (0..30)
        .map(|i| {
            let h = w.actors().spawn(
                MockActorSpec::template("villager")
                    .species("human")
                    .with_id(1000 + i),
            );
            (1000 + i, h)
        })
        .collect();
    w.frame();
    let before: Vec<_> = ids.iter().map(|(_, h)| w.body(*h)).collect();
    let save = w.actors().save();
    w.host.reset_actor_state();
    w.actors().load_save(&save);
    w.frame();
    let after: Vec<_> = ids
        .iter()
        .map(|(id, _)| {
            let h = w
                .actors()
                .handle_of(fablex_bridge_api::PersistentActorId(*id))
                .unwrap();
            w.body(h)
        })
        .collect();
    assert_eq!(before, after);
}

#[test]
fn uninstalling_the_package_mod_falls_back_to_vanilla_with_w612() {
    let tmp = tempfile::tempdir().unwrap();
    let w = World::new();
    let mut mods = base_mods(tmp.path());
    mods.push(write_mod(
        tmp.path(),
        "otherdist",
        None,
        &[
            ("character/bodies.json", OTHER_DIST_BODIES),
            ("m/heavy.modelbin", "mesh"),
        ],
    ));
    w.host.load_resolved_mods(&mods, None);
    let h = w.actors().spawn(
        MockActorSpec::template("villager")
            .species("human")
            .with_id(5),
    );
    w.frame();
    assert_eq!(
        w.eval(
            "framework",
            &format!("return assign({}, 'otherdist:heavy')", h.to_raw())
        ),
        json!("applied")
    );
    let bytes = w.cosave.lock().unwrap().to_bytes().unwrap();
    let save = w.actors().save();

    // New session without otherdist.
    let w2 = World::new();
    *w2.cosave.lock().unwrap() = CoSaveStore::from_bytes(&bytes).unwrap();
    w2.host.load_resolved_mods(&base_mods(tmp.path()), None);
    w2.actors().load_save(&save);
    w2.frame();
    let h2 = w2
        .actors()
        .handle_of(fablex_bridge_api::PersistentActorId(5))
        .unwrap();
    assert_eq!(w2.body(h2), None, "vanilla");
    let ex = w2.host.actor_explain(h2).unwrap();
    assert_eq!(ex["body"]["code"], "FX-W612");
    assert_eq!(w2.logs_with("FX-W612").len(), 1);
}

#[test]
fn assign_to_unloaded_actor_is_replayed_at_model_ready() {
    let tmp = tempfile::tempdir().unwrap();
    let w = World::new();
    w.host.load_resolved_mods(&base_mods(tmp.path()), None);
    let h = w.actors().spawn(
        MockActorSpec::template("villager")
            .species("human")
            .with_id(77),
    );
    w.frame();
    w.actors().unload(h);
    w.frame();
    assert_eq!(
        w.eval("framework", "return assign('77', 'basebody:soft')"),
        json!("pending")
    );
    let h2 = w
        .actors()
        .load(fablex_bridge_api::PersistentActorId(77))
        .unwrap();
    assert_ne!(h, h2);
    w.frame();
    assert_eq!(
        w.body(h2).as_deref(),
        Some("FableExt/bodies/basebody/soft/bodies/soft.modelbin")
    );
    // Stale handle fails cleanly.
    assert_eq!(
        w.eval(
            "framework",
            &format!("return fablex.actors.get({})", h.to_raw())
        ),
        Value::Null
    );
    // Unknown package and exclusive claims.
    assert_eq!(
        w.eval(
            "framework",
            "local ok, e = assign('77', 'nope:x'); return e"
        ),
        json!("FX-E602: unknown body package 'nope:x'")
    );
}

#[test]
fn exclusive_claims_refuse_other_mods_with_e611() {
    let tmp = tempfile::tempdir().unwrap();
    let w = World::new();
    let mut mods = base_mods(tmp.path());
    mods.push(write_mod(
        tmp.path(),
        "rival",
        Some("function assign(a, p) return fablex.bodies.assign(a, p) end"),
        &[],
    ));
    w.host.load_resolved_mods(&mods, None);
    let h = w
        .actors()
        .spawn(MockActorSpec::template("villager").species("human"));
    w.frame();
    assert_eq!(
        w.eval(
            "framework",
            &format!(
                "return assign({}, 'basebody:soft', {{ exclusive = true }})",
                h.to_raw()
            )
        ),
        json!("applied")
    );
    let err = w.eval(
        "rival",
        &format!(
            "local ok, e = assign({}, 'basebody:athletic'); return e",
            h.to_raw()
        ),
    );
    assert!(err.as_str().unwrap().starts_with("FX-E611"), "{err}");
}

#[test]
fn exclusion_list_beats_every_rule_and_assignment() {
    let tmp = tempfile::tempdir().unwrap();
    let mods = base_mods(tmp.path());
    std::fs::create_dir_all(tmp.path().join("_user")).unwrap();
    std::fs::write(
        tmp.path().join("_user/character_exclusions.json"),
        r#"{ "templates": ["guard"], "tags": ["core:age.child"] }"#,
    )
    .unwrap();
    let w = World::new();
    w.host.load_resolved_mods(&mods, None);
    let guard = w
        .actors()
        .spawn(MockActorSpec::template("guard").species("human"));
    let child = w.actors().spawn(
        MockActorSpec::template("kid")
            .species("human")
            .age_class(AgeClass::Child),
    );
    w.frame();
    assert_eq!(w.body(guard), None);
    assert_eq!(w.body(child), None);
    let ex = w.host.actor_explain(child).unwrap();
    assert_eq!(ex["body"]["source"], "excluded");
    assert_eq!(ex["body"]["code"], "FX-I613");
    let e = w.eval(
        "framework",
        &format!(
            "local ok, e = assign({}, 'basebody:soft'); return e",
            guard.to_raw()
        ),
    );
    assert!(e.as_str().unwrap().starts_with("FX-I613"), "{e}");
    // Events still reach filtered subscribers: exclusion is for registries.
    assert_eq!(w.eval("framework", "return seen"), json!(["guard"]));
}

#[test]
fn filters_build_no_payload_when_nobody_matches_and_warn_once_when_unfiltered() {
    let tmp = tempfile::tempdir().unwrap();
    let w = World::new();
    let mut mods = base_mods(tmp.path());
    mods.push(write_mod(
        tmp.path(),
        "noisy",
        Some(
            r#"
            n = 0
            fablex.events.on("actor.spawned", function() n = n + 1 end)
            fablex.events.on("actor.died", function() n = n + 1 end)
            "#,
        ),
        &[],
    ));
    w.host.load_resolved_mods(&mods, None);
    let warn = w.logs_with("without a filter");
    assert_eq!(warn.len(), 1, "one warning per mod: {warn:?}");

    let bus = w.host.event_bus();
    let before = bus.actor_payloads_built();
    for _ in 0..10 {
        w.actors()
            .rebuild_model(w.actors().spawn(MockActorSpec::template("villager")));
    }
    // Drain spawn events (noisy matches those) then count only model_ready.
    w.frame();
    let after_spawn = bus.actor_payloads_built();
    // 10 spawned (noisy, unfiltered) payloads; model_ready had no matching guard subscriber.
    assert_eq!(after_spawn - before, 10);
    assert_eq!(w.eval("noisy", "return n"), json!(10));
    // Emitting actor topics from Lua is refused.
    assert!(w
        .host
        .eval_json_in_mod("noisy", "test", "fablex.events.emit('actor.died', {})")
        .is_err());
}

#[test]
fn tiny_frame_budget_delivers_everything_late_and_in_order() {
    let tmp = tempfile::tempdir().unwrap();
    let w = World::new();
    let mods = vec![write_mod(
        tmp.path(),
        "order",
        Some(
            r#"
            got = {}
            fablex.events.on("actor.model_ready", { templates = { "t" } }, function(ev)
                got[#got + 1] = ev.id
            end)
            "#,
        ),
        &[],
    )];
    w.host.load_resolved_mods(&mods, None);
    w.host.set_frame_settings(FrameSettings {
        budget: Duration::from_nanos(1),
        ..FrameSettings::default()
    });
    for i in 1..=12u64 {
        w.actors().spawn(MockActorSpec::template("t").with_id(i));
    }
    let mut frames = 0;
    loop {
        w.frame();
        frames += 1;
        if w.host.character_stats().events_queued == 0 || frames > 100 {
            break;
        }
    }
    assert!(frames > 1, "a tiny budget spreads delivery over frames");
    let got = w.eval("order", "return got");
    let in_order: Vec<String> = (1..=12).map(|id| id.to_string()).collect();
    assert_eq!(got, json!(in_order));
}

#[test]
fn equipment_coalesces_and_only_equipment_rules_re_evaluate() {
    let tmp = tempfile::tempdir().unwrap();
    let w = World::new();
    let mut mods = base_mods(tmp.path());
    mods.push(write_mod(
        tmp.path(),
        "watcher",
        Some(
            r#"
            eq = 0
            fablex.events.on("actor.equipment_changed", { templates = { "villager" } }, function() eq = eq + 1 end)
            "#,
        ),
        &[],
    ));
    w.host.load_resolved_mods(&mods, None);
    let h = w
        .actors()
        .spawn(MockActorSpec::template("villager").species("human"));
    w.frame();
    let resolves = w.host.character_stats().body_resolves;
    for item in ["a", "b", "c"] {
        w.actors().equip(h, "torso", item);
    }
    w.frame();
    assert_eq!(
        w.eval("watcher", "return eq"),
        json!(1),
        "coalesced per actor per frame"
    );
    assert_eq!(
        w.host.character_stats().body_resolves,
        resolves,
        "no body rule reads equipment, so nothing re-evaluates"
    );

    // A mod with an equipment rule: now equipment changes re-evaluate.
    let tmp2 = tempfile::tempdir().unwrap();
    let w2 = World::new();
    let mut mods2 = base_mods(tmp2.path());
    mods2.push(write_mod(
        tmp2.path(),
        "robes",
        None,
        &[(
            "character/bodies.json",
            r#"{ "rules": [{ "id": "robed", "priority": 5,
                 "when": { "tag": "core:covers.torso" }, "pick": [{ "value": "basebody:soft" }] }] }"#,
        )],
    ));
    w2.host.load_resolved_mods(&mods2, None);
    let h2 = w2
        .actors()
        .spawn(MockActorSpec::template("villager").species("human"));
    w2.frame();
    let r0 = w2.host.character_stats().body_resolves;
    w2.actors().equip(h2, "torso", "robe");
    w2.frame();
    assert!(w2.host.character_stats().body_resolves > r0);
    w2.actors().rebuild_model(h2);
    w2.frame();
    assert_eq!(
        w2.body(h2).as_deref(),
        Some("FableExt/bodies/basebody/soft/bodies/soft.modelbin")
    );
}

#[test]
fn outfits_that_do_not_fit_fall_back_to_vanilla_with_w604() {
    let tmp = tempfile::tempdir().unwrap();
    let w = World::new();
    let mut mods = base_mods(tmp.path());
    mods.push(write_mod(
        tmp.path(),
        "outfits",
        None,
        &[(
            "character/bodies.json",
            r#"{ "families": [{ "id": "outfits:slim" }],
                 "fits": [{ "items": ["slim_dress"], "families": ["outfits:slim"] }] }"#,
        )],
    ));
    w.host.load_resolved_mods(&mods, None);
    let h = w.actors().spawn(
        MockActorSpec::template("guard")
            .species("human")
            .equip("torso", "slim_dress"),
    );
    w.frame();
    assert_eq!(w.body(h), None);
    let ex = w.host.actor_explain(h).unwrap();
    assert_eq!(ex["body"]["code"], "FX-W604");
}

#[test]
fn variant_cap_reuses_packages_in_use() {
    let tmp = tempfile::tempdir().unwrap();
    let w = World::new();
    w.host.set_body_variant_cap(1);
    w.host.load_resolved_mods(&base_mods(tmp.path()), None);
    let hs: Vec<_> = (0..20)
        .map(|_| {
            w.actors().spawn(
                MockActorSpec::template("villager")
                    .species("human")
                    .area("town"),
            )
        })
        .collect();
    w.frame();
    let distinct: std::collections::BTreeSet<_> = hs.iter().filter_map(|h| w.body(*h)).collect();
    assert_eq!(distinct.len(), 1);
}

#[test]
fn lua_actor_and_tag_surface() {
    let tmp = tempfile::tempdir().unwrap();
    let w = World::new();
    w.host.load_resolved_mods(&base_mods(tmp.path()), None);
    w.actors()
        .spawn_player(MockActorSpec::template("hero").species("human"));
    w.actors()
        .spawn(MockActorSpec::template("guard").species("human"));
    w.actors().spawn(MockActorSpec::template("villager"));
    w.frame();
    let v = w.eval(
        "framework",
        r#"
        local p = fablex.actors.player()
        local guards = {}
        for a in fablex.actors.loaded({ tags = { "basebody:guards" } }) do guards[#guards + 1] = a.template end
        local n = 0
        for a in fablex.actors.loaded() do n = n + 1 end
        return {
            player = p.template, handle = p.handle, age = p.age_class,
            guards = guards, n = n,
            has = fablex.tags.has(p, "core:player"),
            tags = fablex.tags.of(p),
            defined = #fablex.tags.defined(),
            bodies = #fablex.bodies.list(),
            body = fablex.bodies.get(p).source,
            live = fablex.has("bodies.assign"),
        }
        "#,
    );
    assert_eq!(v["player"], "hero");
    assert_eq!(v["handle"], 1);
    assert_eq!(v["guards"], json!(["guard"]));
    assert_eq!(v["n"], 3);
    assert_eq!(v["has"], true);
    assert_eq!(v["defined"], 1);
    assert_eq!(v["bodies"], 2);
    assert_eq!(v["body"], "rule");
    assert_eq!(v["live"], true);
    assert!(v["tags"]
        .as_array()
        .unwrap()
        .contains(&json!("core:species.human")));
}

#[test]
fn assign_records_and_reports_not_applied_yet_without_the_capability() {
    let tmp = tempfile::tempdir().unwrap();
    // A bridge with no actor world: the real game today.
    let host = ScriptHost::with_mock_bridge();
    host.load_resolved_mods(&base_mods(tmp.path()), None);
    let v = host
        .eval_json_in_mod(
            "framework",
            "test",
            "return { assign('12', 'basebody:soft'), fablex.has('bodies.assign') }",
        )
        .unwrap();
    assert_eq!(v, json!(["not_applied_yet", false]));
    assert!(host
        .cosave()
        .lock()
        .unwrap()
        .scoped("framework")
        .unwrap()
        .actor(12)
        .unwrap()
        .get("fablex.body")
        .unwrap()
        .is_some());
}

#[test]
fn console_actor_explain_names_winner_and_loser() {
    let tmp = tempfile::tempdir().unwrap();
    let w = World::new();
    let mut mods = base_mods(tmp.path());
    mods.push(write_mod(
        tmp.path(),
        "otherdist",
        None,
        &[
            ("character/bodies.json", OTHER_DIST_BODIES),
            ("m/heavy.modelbin", "mesh"),
        ],
    ));
    w.host.load_resolved_mods(&mods, None);
    let guard = w
        .actors()
        .spawn(MockActorSpec::template("guard").species("human"));
    w.frame();
    let mut console = fablex_script::Console::new(Arc::clone(&w.host));
    console.submit(&format!("actor explain {}", guard.to_raw()));
    let text: Vec<String> = console.view().lines.into_iter().map(|l| l.text).collect();
    let all = text.join("\n");
    assert!(
        all.contains("body: otherdist:heavy  mod otherdist  rule otherdist:guards"),
        "{all}"
    );
    assert!(
        all.contains("lost: rule basebody:guards (basebody)"),
        "{all}"
    );
    assert!(all.contains("more specific"), "{all}");
    console.submit("actor list");
    console.submit("help");
    let all: String = console
        .view()
        .lines
        .into_iter()
        .map(|l| l.text + "\n")
        .collect();
    assert!(all.contains("actor explain <who>"));
    assert!(all.contains("guard"));
}

#[test]
#[ignore = "scale bench; run with --ignored --nocapture"]
fn bench_500_actors_20_filtered_subscribers() {
    let tmp = tempfile::tempdir().unwrap();
    let w = World::new();
    let mut lua = String::new();
    for i in 0..20 {
        lua.push_str(&format!(
            "fablex.events.on('actor.model_ready', {{ tags = {{ 'basebody:t{i}' }} }}, function() end)\n"
        ));
    }
    let mut mods = base_mods(tmp.path());
    mods.push(write_mod(tmp.path(), "subs", Some(&lua), &[]));
    w.host.load_resolved_mods(&mods, None);
    w.host.set_frame_settings(FrameSettings {
        budget: Duration::ZERO,
        ..FrameSettings::default()
    });
    for _ in 0..500 {
        w.actors()
            .spawn(MockActorSpec::template("villager").species("human"));
    }
    let start = std::time::Instant::now();
    w.frame();
    let took = start.elapsed();
    println!(
        "500 actors loading, 20 filtered subscribers (none matching): {:.2} ms, payloads built: {}",
        took.as_secs_f64() * 1000.0,
        w.host.event_bus().actor_payloads_built()
    );
}

#[test]
fn deferred_actor_events_resume_only_for_unattempted_listeners() {
    let w = World::new();
    for id in ["busy", "healthy"] {
        w.host
            .load_inline_mod(
                id,
                "listener.lua",
                &format!(
                    r#"
            first, second = "", ""
            fablex.events.on("actor.spawned", function(ev)
                first = first .. ev.template
                if "{id}" == "busy" and first == "a" then
                    local n = 0
                    for i = 1, 12000 do n = n + i end
                end
            end)
            fablex.events.on("actor.spawned", function(ev) second = second .. ev.template end)
        "#
                ),
                Some(fablex_scene::LuaLimits {
                    max_instructions_per_tick: 5_000,
                    ..Default::default()
                }),
                None,
            )
            .unwrap();
    }
    for (id, template) in [(101, "a"), (102, "b")] {
        w.actors()
            .spawn(MockActorSpec::template(template).with_id(id));
    }
    w.frame();
    assert_eq!(w.eval("busy", "return {first, second}"), json!(["a", ""]));
    assert_eq!(
        w.eval("healthy", "return {first, second}"),
        json!(["ab", "ab"])
    );
    w.frame();
    for id in ["busy", "healthy"] {
        assert_eq!(w.eval(id, "return {first, second}"), json!(["ab", "ab"]));
    }
}

/// An integer means a session handle, so an ID given as a number would name the wrong actor when
/// a script passes it back.
#[test]
fn persistent_ids_are_strings_that_scripts_can_pass_back() {
    let w = World::new();
    let dir = tempfile::tempdir().unwrap();
    let m = write_mod(
        dir.path(),
        "ids",
        Some(
            r#"fablex.events.on("actor.model_ready", { templates = { "guard" } }, function(ev)
                 EV = ev
               end)"#,
        ),
        &[],
    );
    w.host.load_resolved_mods(&[m], None);
    let h = w.actors().spawn(MockActorSpec::template("guard"));
    w.frame();
    w.frame();
    let got = w.eval(
        "ids",
        r#"local facts = fablex.actors.get(EV.id)
           return { type(EV.id), type(facts.id), type(facts.persistent_id), facts.handle,
                    EV.id == facts.persistent_id, fablex.cosave.actor(EV.id).id == EV.id }"#,
    );
    assert_eq!(
        got,
        json!(["string", "string", "string", h.to_raw(), true, true])
    );
}
