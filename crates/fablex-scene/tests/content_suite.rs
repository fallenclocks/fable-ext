//! New content: `content/*.json` records, `new_assets/`, conflicts and engine registration.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use fablex_abi::{FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR};
use fablex_bridge_api::{EngineBridge, MockEngineBridge, VPath};
use fablex_scene::content::register_content;
use fablex_scene::{
    check_mods_dir, ContentIdLedger, ErrorCode, SceneCheckOptions, SceneCheckOutcome, Severity,
};
use serde_json::{json, Value};
use tempfile::TempDir;

fn write_mod(
    root: &Path,
    mod_id: &str,
    deps: &[&str],
    content: Option<Value>,
    files: &[(&str, &str)],
) {
    let dir = root.join(mod_id);
    std::fs::create_dir_all(&dir).unwrap();
    let deps: serde_json::Map<String, Value> =
        deps.iter().map(|d| ((*d).to_owned(), json!("*"))).collect();
    let manifest = json!({
        "schema_version": 1,
        "mod_id": mod_id,
        "name": format!("Test {mod_id}"),
        "version": "1.0.0",
        "author": "Tester",
        "abi_version": format!("{FABLEX_ABI_MAJOR}.{FABLEX_ABI_MINOR}"),
        "dependencies": deps,
    });
    std::fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
    if let Some(c) = content {
        std::fs::create_dir_all(dir.join("content")).unwrap();
        std::fs::write(dir.join("content").join("items.json"), c.to_string()).unwrap();
    }
    for (rel, body) in files {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }
}

fn check(root: &Path) -> SceneCheckOutcome {
    check_mods_dir(root, &SceneCheckOptions::default())
}

fn codes(o: &SceneCheckOutcome) -> Vec<(ErrorCode, Vec<String>)> {
    o.report
        .diagnostics
        .iter()
        .map(|d| (d.code, d.mods.clone()))
        .collect()
}

#[test]
fn records_resolve_ids_templates_assets_and_ext() {
    let tmp = TempDir::new().unwrap();
    write_mod(
        tmp.path(),
        "swords",
        &[],
        Some(json!({"items": [
            {"id": "flame_sword", "template": "fable:iron_sword", "name": "Flame Sword",
             "assets": {"mesh": "meshes/flame.modelbin", "icon": "fable:ui/icons/iron_sword.dds"},
             "ext": {"loot/tier": 3}},
            {"id": "swords:ice_sword", "template": "flame_sword"}
        ]})),
        &[("new_assets/meshes/flame.modelbin", "x")],
    );
    let o = check(tmp.path());
    assert!(o.report.diagnostics.is_empty(), "{:?}", codes(&o));
    let ids: Vec<&str> = o.content.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["swords:flame_sword", "swords:ice_sword"]);
    let flame = o.content.get("swords:flame_sword").unwrap();
    assert_eq!(
        flame.assets["mesh"].as_str(),
        "fablex_content/swords/meshes/flame.modelbin"
    );
    assert_eq!(flame.assets["icon"].as_str(), "ui/icons/iron_sword.dds");
    assert_eq!(flame.ext["loot/tier"], json!(3));
    assert_eq!(
        o.content.get("swords:ice_sword").unwrap().template,
        "swords:flame_sword"
    );
    // The new file is mounted under the mod's own namespace.
    let vp = VPath::new("fablex_content/swords/meshes/flame.modelbin").unwrap();
    assert_eq!(o.vfs.layers_for(&vp).len(), 1);
}

#[test]
fn foreign_namespace_duplicates_and_bad_files_are_e240_e241() {
    let tmp = TempDir::new().unwrap();
    write_mod(
        tmp.path(),
        "thief",
        &[],
        Some(json!({"items": [
            {"id": "other:sword", "template": "fable:iron_sword"},
            {"id": "a", "template": "fable:iron_sword"},
            {"id": "a", "template": "fable:iron_sword"},
            {"id": "b", "template": "fable:iron_sword", "ext": {"no_namespace": 1}}
        ]})),
        &[("content/broken.json", "{not json")],
    );
    let o = check(tmp.path());
    let c = codes(&o);
    assert_eq!(
        c.iter().filter(|(k, _)| *k == ErrorCode::FxE241).count(),
        2,
        "{c:?}"
    );
    assert_eq!(
        c.iter().filter(|(k, _)| *k == ErrorCode::FxE240).count(),
        2,
        "{c:?}"
    );
    let ids: Vec<&str> = o.content.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["thief:a"]);
    assert!(o
        .report
        .diagnostics
        .iter()
        .all(|d| d.severity == Severity::Error && d.mods == ["thief"]));
}

#[test]
fn references_need_dependencies_and_must_resolve() {
    let tmp = TempDir::new().unwrap();
    write_mod(
        tmp.path(),
        "base_pack",
        &[],
        Some(json!({"items": [{"id": "staff", "template": "fable:iron_sword"}]})),
        &[("new_assets/staff.modelbin", "x")],
    );
    write_mod(
        tmp.path(),
        "addon",
        &["base_pack"],
        Some(json!({"items": [
            {"id": "ok", "template": "base_pack:staff", "assets": {"mesh": "base_pack:staff.modelbin"}},
            {"id": "missing_file", "template": "fable:iron_sword", "assets": {"mesh": "nope.modelbin"}},
            {"id": "missing_tpl", "template": "base_pack:wand"},
            {"id": "cycle_a", "template": "cycle_b"},
            {"id": "cycle_b", "template": "cycle_a"},
            {"id": "after_cycle", "template": "cycle_a"}
        ]})),
        &[],
    );
    write_mod(
        tmp.path(),
        "no_dep",
        &[],
        Some(json!({"items": [{"id": "x", "template": "base_pack:staff"}]})),
        &[],
    );
    let o = check(tmp.path());
    let ids: Vec<&str> = o.content.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["base_pack:staff", "addon:ok"], "{:?}", codes(&o));
    assert!(o.content.get("addon:ok").is_some());
    assert!(o.content.get("base_pack:staff").is_some());
    assert_eq!(o.content.len(), 2, "{:?}", codes(&o));
    let e242: Vec<&str> = o
        .report
        .diagnostics
        .iter()
        .filter(|d| d.code == ErrorCode::FxE242)
        .map(|d| d.what.as_str())
        .collect();
    assert!(e242.iter().any(|w| w.contains("missing_file")), "{e242:?}");
    assert!(e242.iter().any(|w| w.contains("missing_tpl")), "{e242:?}");
    assert!(
        e242.iter().any(|w| w.contains("chain of templates")),
        "{e242:?}"
    );
    assert!(e242.iter().any(|w| w.contains("after_cycle")), "{e242:?}");
    assert!(e242.iter().any(|w| w.contains("no_dep:x")), "{e242:?}");
}

#[test]
fn templates_are_ordered_before_their_copies() {
    let tmp = TempDir::new().unwrap();
    write_mod(
        tmp.path(),
        "chain",
        &[],
        Some(json!({"items": [
            {"id": "c", "template": "b"},
            {"id": "b", "template": "a"},
            {"id": "a", "template": "fable:iron_sword"}
        ]})),
        &[],
    );
    let o = check(tmp.path());
    let ids: Vec<&str> = o.content.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["chain:a", "chain:b", "chain:c"]);
}

#[test]
fn extend_conflicts_are_w243_and_later_mod_wins() {
    let tmp = TempDir::new().unwrap();
    write_mod(
        tmp.path(),
        "items",
        &[],
        Some(
            json!({"items": [{"id": "sword", "template": "fable:iron_sword", "ext": {"loot/tier": 1}}]}),
        ),
        &[],
    );
    write_mod(
        tmp.path(),
        "loot_a",
        &["items"],
        Some(json!({"extend": [{"id": "items:sword", "ext": {"loot/tier": 2, "shop/price": 10}}]})),
        &[],
    );
    write_mod(
        tmp.path(),
        "loot_b",
        &["items", "loot_a"],
        Some(json!({"extend": [{"id": "items:sword", "ext": {"loot/tier": 5}}]})),
        &[],
    );
    write_mod(
        tmp.path(),
        "stranger",
        &[],
        Some(
            json!({"extend": [{"id": "items:sword", "ext": {"loot/tier": 9}}, {"id": "items:nothing", "ext": {"a/b": 1}}]}),
        ),
        &[],
    );
    let o = check(tmp.path());
    let sword = o.content.get("items:sword").unwrap();
    assert_eq!(sword.ext["loot/tier"], json!(5));
    assert_eq!(sword.ext_set_by["loot/tier"], "loot_b");
    assert_eq!(sword.ext["shop/price"], json!(10));
    let w243: Vec<_> = o
        .report
        .diagnostics
        .iter()
        .filter(|d| d.code == ErrorCode::FxW243)
        .collect();
    assert_eq!(w243.len(), 2, "{:?}", codes(&o)); // items->loot_a, loot_a->loot_b
    assert!(w243.iter().all(|d| d.severity == Severity::Warning));
    assert_eq!(w243[1].mods, ["loot_a", "loot_b"]);
    // stranger: no dependency, and an unknown record.
    assert_eq!(
        o.report
            .diagnostics
            .iter()
            .filter(|d| d.code == ErrorCode::FxE242 && d.mods.contains(&"stranger".to_owned()))
            .count(),
        2
    );
}

#[test]
fn replacing_another_mods_new_file_is_w244_and_foreign_paths_e241() {
    let tmp = TempDir::new().unwrap();
    write_mod(
        tmp.path(),
        "owner",
        &[],
        None,
        &[("new_assets/tex/a.dds", "orig")],
    );
    write_mod(
        tmp.path(),
        "retex",
        &["owner"],
        None,
        &[
            ("assets/fablex_content/owner/tex/a.dds", "new"),
            ("assets/fablex_content/owner/tex/b.dds", "sneaky"),
            ("assets/FABLEX_CONTENT/loose.dds", "sneaky"),
        ],
    );
    let o = check(tmp.path());
    let w244: Vec<_> = o
        .report
        .diagnostics
        .iter()
        .filter(|d| d.code == ErrorCode::FxW244)
        .collect();
    assert_eq!(w244.len(), 1, "{:?}", codes(&o));
    assert_eq!(w244[0].mods, ["owner", "retex"]);
    assert!(w244[0].why.contains("loads after"));
    assert_eq!(
        o.report
            .diagnostics
            .iter()
            .filter(|d| d.code == ErrorCode::FxE241)
            .count(),
        2,
        "{:?}",
        codes(&o)
    );
    // a.dds: the replacement wins; b.dds is not mounted at all.
    let a = VPath::new("fablex_content/owner/tex/a.dds").unwrap();
    let top = o.vfs.layers_for(&a).last().unwrap();
    assert_eq!(top.mod_id, "retex");
    let b = VPath::new("fablex_content/owner/tex/b.dds").unwrap();
    assert!(o.vfs.layers_for(&b).is_empty());
}

#[test]
fn register_content_creates_items_and_drops_refused_chains() {
    let tmp = TempDir::new().unwrap();
    write_mod(
        tmp.path(),
        "arms",
        &[],
        Some(json!({"items": [
            {"id": "a", "template": "fable:iron_sword"},
            {"id": "b", "template": "a"},
            {"id": "c", "template": "b"},
            {"id": "lonely", "template": "fable:no_such_item"}
        ]})),
        &[],
    );
    let mut o = check(tmp.path());
    assert_eq!(o.content.len(), 4);

    // No content surface: nothing created, records kept.
    let bare = MockEngineBridge::new();
    let mut ledger = ContentIdLedger::new();
    let r = register_content(&mut o.content, &bare, &mut ledger);
    assert!(!r.engine_available);
    assert_eq!(o.content.len(), 4);
    assert!(ledger.is_empty());

    let bridge = MockEngineBridge::new()
        .with_mock_gameplay()
        .with_mock_content();
    assert!(bridge.capabilities().has("content.items"));
    bridge.mock_content().unwrap().refuse("arms:b");
    let r = register_content(&mut o.content, &bridge, &mut ledger);
    assert!(r.engine_available);
    assert_eq!(r.created.keys().collect::<Vec<_>>(), ["arms:a"]);
    let failed: BTreeMap<&str, &str> = r
        .failed
        .iter()
        .map(|f| (f.id.as_str(), f.reason.as_str()))
        .collect();
    assert_eq!(failed.len(), 3, "{failed:?}");
    assert!(failed["arms:c"].contains("was not created"));
    assert!(failed["arms:lonely"].contains("no item"));
    assert_eq!(
        o.content.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["arms:a"]
    );
    assert!(o.content.is_created("arms:a"));

    // The gameplay bridge now knows the new item, under the ledger's number.
    let g = bridge.query_gameplay().unwrap();
    assert_eq!(g.add_item("arms:a", 2).unwrap(), 2);
    assert!(g.known_item_ids().contains(&"arms:a".to_owned()));
    assert_eq!(
        bridge.mock_gameplay().unwrap().items_by_raw_id()[&ledger.get("arms:a").unwrap()],
        2
    );
    // All four IDs got numbers, so they keep them if they are fixed later.
    assert_eq!(ledger.len(), 4);
}

#[test]
fn example_mod_checks_clean() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let tmp = TempDir::new().unwrap();
    copy_dir(&root.join("new-item"), &tmp.path().join("flame-sword"));
    let o = check(tmp.path());
    assert!(o.report.diagnostics.is_empty(), "{:?}", codes(&o));
    assert!(o.content.get("flame-sword:flame_sword").is_some());
}

#[test]
fn register_content_reallocates_ledger_when_bridge_range_changes() {
    let dir = TempDir::new().unwrap();
    write_mod(
        dir.path(),
        "arms",
        &[],
        Some(json!({
            "schema_version": 1,
            "items": [{ "id": "blade", "template": "fable:health_potion" }]
        })),
        &[],
    );
    let mut o = check(dir.path());
    // Seed ledger with an old placeholder range completely disjoint from PLACEHOLDER_CONTENT_RANGE.
    let old_range = fablex_scene::RawIdRange {
        first: 0x1000_0000,
        last: 0x1000_FFFF,
    };
    let mut ledger = ContentIdLedger::new();
    ledger
        .allocate(["arms:blade"], old_range, &BTreeSet::new())
        .unwrap();
    let old_raw = ledger.get("arms:blade").unwrap();
    assert!(old_range.contains(old_raw));

    let bridge = MockEngineBridge::new()
        .with_mock_gameplay()
        .with_mock_content();
    let reg = register_content(&mut o.content, &bridge, &mut ledger);
    let realloc = reg
        .reallocated_scheme
        .expect("range change must trigger reallocation");
    assert_eq!(realloc.reallocated_count, 1);
    let new_raw = ledger.get("arms:blade").unwrap();
    assert_ne!(new_raw, old_raw);
    assert!(fablex_bridge_api::PLACEHOLDER_CONTENT_RANGE.contains(new_raw));
    assert_eq!(reg.created.get("arms:blade"), Some(&new_raw));
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            copy_dir(&p, &to.join(e.file_name()));
        } else {
            std::fs::copy(&p, to.join(e.file_name())).unwrap();
        }
    }
}
