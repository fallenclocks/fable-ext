//! Narrow failure for unresolved address-library IDs (`FX-E304`).

use fablex_scene::diagnostics::{ErrorCode, Severity};
use fablex_scene::manifest::ModManifest;
use fablex_scene::required_ids::apply_required_ids;
use fablex_scene::solver::ResolvedMod;
use serde_json::json;

fn resolved(value: serde_json::Value, priority: u64) -> ResolvedMod {
    let manifest =
        ModManifest::from_json_str(&value.to_string(), None, None).expect("valid manifest");
    ResolvedMod {
        mod_id: manifest.mod_id.clone(),
        priority,
        manifest,
        mod_dir: None,
        real_path: None,
        source_mod_name: None,
    }
}

fn base(mod_id: &str) -> serde_json::Value {
    json!({
        "schema_version": 1,
        "mod_id": mod_id,
        "name": mod_id,
        "version": "1.0.0",
        "abi_version": format!("{}.{}", fablex_abi::FABLEX_ABI_MAJOR, fablex_abi::FABLEX_ABI_MINOR)
    })
}

fn lookup(id: &str) -> Result<(), String> {
    match id {
        "player.apply_damage" | "world.spawn_item" => Ok(()),
        "player.get_health" => Err("signature #0: FX-E303: pattern '...' is ambiguous".into()),
        other => Err(format!("'{other}' is not defined in the table")),
    }
}

#[test]
fn missing_id_disables_only_that_mod_and_its_dependents() {
    let mut cheats = base("cheat_menu");
    cheats["requires_ids"] = json!(["world.spawn_item", "player.get_health"]);
    let mut addon = base("cheat_menu_addon");
    addon["dependencies"] = json!({ "cheat_menu": "^1.0.0" });
    let mut addon2 = base("addon_of_addon");
    addon2["dependencies"] = json!({ "cheat_menu_addon": "^1.0.0" });
    let mut soft = base("soft_user");
    soft["optional_dependencies"] = json!({ "cheat_menu": "^1.0.0" });
    let mut healthy = base("damage_tweaks");
    healthy["requires_ids"] = json!(["player.apply_damage"]);

    let mods = vec![
        resolved(cheats, 0),
        resolved(healthy, 1),
        resolved(addon2, 2),
        resolved(addon, 3),
        resolved(soft, 4),
        resolved(base("plain"), 5),
    ];
    let out = apply_required_ids(mods, lookup, "table v1, build aaaaaaaaaaaa (unknown)");

    let kept: Vec<&str> = out.kept.iter().map(|m| m.mod_id.as_str()).collect();
    assert_eq!(kept, vec!["damage_tweaks", "soft_user", "plain"]);
    assert_eq!(
        out.disabled,
        vec!["cheat_menu", "cheat_menu_addon", "addon_of_addon"]
    );
    assert!(out
        .diagnostics
        .iter()
        .all(|d| d.code == ErrorCode::FxE304 && d.severity == Severity::Warning));

    let first = &out.diagnostics[0];
    assert!(first.what.contains("player.get_health"), "{}", first.what);
    assert!(!first.what.contains("world.spawn_item"), "{}", first.what);
    assert!(
        first.why.contains("table v1, build aaaaaaaaaaaa"),
        "{}",
        first.why
    );
    assert!(first.why.contains("FX-E303"), "{}", first.why);
}

#[test]
fn no_requirements_keeps_everything() {
    let mods = vec![resolved(base("one"), 0), resolved(base("two"), 1)];
    let out = apply_required_ids(mods, |_| Err("nothing resolves".into()), "x");
    assert_eq!(out.kept.len(), 2);
    assert!(out.disabled.is_empty() && out.diagnostics.is_empty());
}

#[test]
fn manifest_rejects_bad_or_duplicate_ids() {
    for (ids, needle) in [
        (json!(["Player.ApplyDamage"]), "invalid requires_ids entry"),
        (json!(["apply_damage"]), "invalid requires_ids entry"),
        (
            json!(["player.apply_damage", "player.apply_damage"]),
            "duplicate",
        ),
    ] {
        let mut m = base("bad_ids");
        m["requires_ids"] = ids;
        let err = ModManifest::from_json_str(&m.to_string(), None, None).expect_err("must fail");
        assert!(err.why.contains(needle), "{needle} not in {}", err.why);
    }
}
