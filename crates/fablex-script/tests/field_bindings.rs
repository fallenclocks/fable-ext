//! `fablex.addr.field`, `read_field`, `write_field` and `deref` against the mock game. The
//! same script runs unchanged on a second build where every larger field moved.

use std::sync::Arc;

use fablex_abi::{FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR};
use fablex_addrlib::{Addressing, MockAddressing, MockWorld};
use fablex_scene::{ModManifest, ResolvedMod};
use fablex_script::ScriptHost;
use serde_json::json;

const CHEAT: &str = r#"
    local player, err = fablex.addr.deref("world.player_singleton")
    assert(player, err)
    local hp = fablex.addr.read_field(player, "character.health")
    offset = fablex.addr.field("character.health")
    gold_before = fablex.addr.read_field(player, "player.gold")
    assert(fablex.addr.write_field(player, "player.gold", gold_before + 1000))
    assert(fablex.addr.write_field(player, "character.health", hp * 2))
    health_after = fablex.addr.read_field(player, "character.health")
    local inv = fablex.addr.read_field(player, "player.inventory")
    items = fablex.addr.read_field(inv, "inventory.count")
    local _, bad = fablex.addr.write_field(player, "player.gold", 1.5)
    fraction_error = bad
    local _, bad_ptr = fablex.addr.read_field(16, "player.gold")
    null_error = bad_ptr
    undeclared_ok = pcall(fablex.addr.field, "character.max_health")
    local _, not_addr = fablex.addr.resolve_id("character.health")
    resolve_error = not_addr
"#;

fn cheat_mod(dir: &std::path::Path) -> ResolvedMod {
    let mod_dir = dir.join("cheats");
    std::fs::create_dir_all(mod_dir.join("scripts")).unwrap();
    std::fs::write(mod_dir.join("scripts/main.lua"), CHEAT).unwrap();
    let manifest = json!({
        "schema_version": 1,
        "mod_id": "cheats",
        "name": "cheats",
        "version": "1.0.0",
        "abi_version": format!("{FABLEX_ABI_MAJOR}.{FABLEX_ABI_MINOR}"),
        "requires_ids": [
            "world.player_singleton", "character.health", "player.gold",
            "player.inventory", "inventory.count"
        ],
    });
    ResolvedMod {
        mod_id: "cheats".to_owned(),
        priority: 0,
        manifest: ModManifest::from_json_value(manifest, Some("cheats"), None).unwrap(),
        mod_dir: Some(mod_dir),
        real_path: None,
        source_mod_name: None,
    }
}

#[test]
fn the_same_script_works_on_two_builds() {
    for (code_shift, field_shift) in [(0, 0), (0x40, 0x28)] {
        let tmp = tempfile::tempdir().unwrap();
        let addressing = Arc::new(MockAddressing::new(Arc::new(MockWorld::new(
            code_shift,
            field_shift,
        ))));
        let host = ScriptHost::with_mock_bridge();
        host.set_addressing(Some(addressing.clone() as Arc<dyn Addressing>));
        host.load_resolved_mods(&[cheat_mod(tmp.path())], None);
        assert!(
            !host.is_quarantined("cheats"),
            "script failed on shift {field_shift}"
        );
        let get = |expr: &str| host.eval_json_in_mod("cheats", "t", expr).unwrap();
        assert_eq!(get("return offset"), json!(0x130 + field_shift));
        assert_eq!(get("return gold_before"), json!(250));
        assert_eq!(get("return health_after"), json!(200.0));
        assert_eq!(get("return items"), json!(3));
        assert_eq!(get("return undeclared_ok"), json!(false));
        for (var, want) in [
            ("fraction_error", "needs an integer"),
            ("null_error", "no readable memory"),
            ("resolve_error", "is a field offset"),
        ] {
            let got = get(&format!("return {var}"));
            assert!(
                got.as_str().is_some_and(|s| s.contains(want)),
                "{var}: {got}"
            );
        }
        // The write really landed in the game's memory.
        let gold = fablex_addrlib::read_field(
            addressing.as_ref(),
            fablex_addrlib::mockworld::PLAYER_ADDRESS,
            "player.gold",
        )
        .unwrap();
        assert_eq!(gold, fablex_bridge_api::FieldValue::Int(1250));
    }
}
