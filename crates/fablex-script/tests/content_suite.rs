//! `fablex.content`: records from `content/*.json`, read-only from Lua.

use std::sync::Arc;

use fablex_bridge_api::{EngineBridge, MockEngineBridge};
use fablex_scene::content::{collect_content, register_content};
use fablex_scene::{ContentIdLedger, ContentRegistry};
use fablex_script::{ScriptHost, ScriptHostOptions};
use serde_json::{json, Value as JsonValue};

fn registry_and_bridge() -> (ContentRegistry, Arc<MockEngineBridge>) {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = tmp.path().join("arms");
    std::fs::create_dir_all(dir.join("content")).unwrap();
    std::fs::write(
        dir.join("manifest.json"),
        json!({"schema_version": 1, "mod_id": "arms", "name": "Arms", "version": "1.0.0",
               "author": "T", "abi_version": "0.3"})
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        dir.join("content/items.json"),
        json!({"items": [
            {"id": "flame", "template": "fable:iron_sword", "name": "Flame", "ext": {"loot/tier": 3, "loot/tags": ["fire"]}},
            {"id": "plain", "template": "flame"}
        ]})
        .to_string(),
    )
    .unwrap();
    let found = fablex_scene::discover_mods_dir(tmp.path()).unwrap();
    let solved = fablex_scene::LoadOrderSolver::solve(
        &found.candidates,
        found.diagnostics,
        &fablex_scene::SolveOptions::default(),
    );
    let mut reg = collect_content(&solved.ordered_mods, &Default::default(), None).registry;
    let bridge = Arc::new(
        MockEngineBridge::new()
            .with_mock_gameplay()
            .with_mock_content()
            .with_cosave_isolation(),
    );
    register_content(&mut reg, bridge.as_ref(), &mut ContentIdLedger::new());
    (reg, bridge)
}

fn host(reg: Option<ContentRegistry>, bridge: Arc<MockEngineBridge>) -> ScriptHost {
    let host = ScriptHost::new(ScriptHostOptions {
        engine_bridge: bridge as Arc<dyn EngineBridge>,
        ..Default::default()
    });
    host.set_content(reg.map(Arc::new));
    host.load_inline_mod("reader", "scripts/main.lua", "", None, None)
        .unwrap();
    host
}

fn eval(host: &ScriptHost, src: &str) -> JsonValue {
    host.exec_in_mod("reader", "t.lua", src)
        .unwrap_or_else(|d| panic!("lua failed: {} / {}", d.what, d.why))
}

#[test]
fn get_list_and_ext_read_records() {
    let (reg, bridge) = registry_and_bridge();
    let h = host(Some(reg), bridge);
    assert_eq!(
        eval(&h, "return fablex.content.is_available()"),
        json!(true)
    );
    let rec = eval(&h, "return fablex.content.get('arms:flame')");
    assert_eq!(rec["id"], "arms:flame");
    assert_eq!(rec["mod"], "arms");
    assert_eq!(rec["kind"], "item");
    assert_eq!(rec["name"], "Flame");
    assert_eq!(rec["created"], true);
    assert_eq!(rec["ext"]["loot/tier"], 3);
    assert_eq!(
        eval(&h, "return fablex.content.get('arms:nope')"),
        JsonValue::Null
    );
    assert_eq!(
        eval(&h, "return fablex.content.list()"),
        json!(["arms:flame", "arms:plain"])
    );
    assert_eq!(
        eval(&h, "return fablex.content.list({ext = 'loot/tier'})"),
        json!(["arms:flame"])
    );
    assert_eq!(
        eval(&h, "return #fablex.content.list({mod = 'other'})"),
        json!(0)
    );
    assert_eq!(
        eval(
            &h,
            "return fablex.content.ext('arms:flame', 'loot/tags')[1]"
        ),
        json!("fire")
    );
    // Records are copies: changing one does not change the next read.
    assert_eq!(
        eval(
            &h,
            "local r = fablex.content.get('arms:flame'); r.ext['loot/tier'] = 99\n\
             return fablex.content.ext('arms:flame', 'loot/tier')"
        ),
        json!(3)
    );
    // New items work with the inventory.
    assert_eq!(
        eval(&h, "return fablex.inventory.add_item('arms:plain', 2)"),
        json!(2)
    );
}

#[test]
fn bad_arguments_raise_and_no_registry_is_empty() {
    let (reg, bridge) = registry_and_bridge();
    let h = host(Some(reg), Arc::clone(&bridge));
    let err = eval(
        &h,
        "local ok, e = pcall(fablex.content.list, {colour = 'red'}) return tostring(e)",
    );
    assert!(
        err.as_str().unwrap().contains("unknown filter 'colour'"),
        "{err}"
    );
    let err = eval(
        &h,
        "local ok, e = pcall(fablex.content.get, 5) return tostring(e)",
    );
    assert!(err.as_str().unwrap().contains("must be a string"), "{err}");

    let bare = host(None, Arc::new(MockEngineBridge::new()));
    assert_eq!(eval(&bare, "return #fablex.content.list()"), json!(0));
    assert_eq!(
        eval(&bare, "return fablex.content.is_available()"),
        json!(false)
    );
    assert_eq!(
        eval(&bare, "return fablex.content.get('arms:flame')"),
        JsonValue::Null
    );
}

#[test]
fn cosave_isolation_gate_refuses_mod_items_until_capability_is_on() {
    let (reg, bridge) = registry_and_bridge();
    bridge.set_cosave_isolation(false);
    let h = host(Some(reg), Arc::clone(&bridge));
    // Base-game items remain allowed when cosave.isolation is off.
    assert_eq!(
        eval(
            &h,
            "return fablex.inventory.add_item('fable:health_potion', 2)"
        ),
        json!(2)
    );
    // Mod-range items are refused while cosave.isolation is off (Rule 9).
    let err = eval(
        &h,
        "local ok, e = pcall(fablex.inventory.add_item, 'arms:plain', 2)\n\
         assert(not ok, 'mod item must be refused while cosave.isolation is off')\n\
         return tostring(e)",
    );
    assert!(
        err.as_str().unwrap().contains("cosave.isolation"),
        "expected cosave.isolation gate message, got {err}"
    );
    // Turning cosave.isolation back on allows adding the mod-range item.
    bridge.set_cosave_isolation(true);
    assert_eq!(
        eval(&h, "return fablex.inventory.add_item('arms:plain', 2)"),
        json!(2)
    );
}
