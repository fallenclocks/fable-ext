//! IDs in the game's DLLs (synthetic fixtures only, no game binaries involved).

use fablex_addrlib::testing::{sample_game, sample_table_json};
use fablex_addrlib::{regenerate, resolve, IdTable, NewBuild, PeImage, ResolveOptions, Rva};
use serde_json::{json, Value};

const DLL: &str = "game-core.dll";
const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// The sample table with every ID but `player.apply_damage` in [`DLL`].
fn table_json() -> Value {
    let mut t: Value = serde_json::from_str(sample_table_json()).unwrap();
    for (name, entry) in t["ids"].as_object_mut().unwrap() {
        if name != "player.apply_damage" {
            entry["module"] = json!(DLL);
        }
    }
    t
}

fn table() -> IdTable {
    IdTable::from_json(&table_json().to_string()).unwrap()
}

fn refused(t: &Value) -> String {
    IdTable::from_json(&t.to_string()).unwrap_err().to_string()
}

#[test]
fn the_exe_and_a_dll_are_resolved_and_regenerated_apart() {
    let game = sample_game(0, false, false);
    let bytes = game.builder.build_file();
    let image = PeImage::from_file_bytes(&bytes).unwrap();
    let whole = table();
    let options = ResolveOptions::default();

    // The same bytes stand for both files: an ID of the DLL is not looked for in the EXE.
    let exe = resolve(&whole, SHA, &image, &options);
    assert_eq!(
        exe.resolved.keys().collect::<Vec<_>>(),
        ["player.apply_damage"]
    );
    assert!(exe.failed.is_empty(), "{:?}", exe.failed);

    let part = whole.part(DLL);
    let dll = resolve(&part, SHA_B, &image, &options);
    assert_eq!(dll.resolved.len(), whole.ids.len() - 1);
    assert!(!dll.resolved.contains_key("player.apply_damage"));

    let build = |sha: &str| NewBuild {
        exe_sha256: sha.to_owned(),
        exe_version: String::new(),
        steam_build_id: None,
    };
    let (part, _) = regenerate(&part, &build(SHA_B), &image).unwrap();
    let whole = whole.with_part(DLL, part).unwrap();
    let (whole, _) = regenerate(&whole, &build(SHA), &image).unwrap();
    assert_eq!(whole.builds[SHA].offsets.len(), 1);
    assert_eq!(whole.table_version, 3);
    for (id, rva) in &game.expected {
        if *id != "player.apply_damage" {
            assert_eq!(whole.module_builds[DLL][SHA_B].offsets[*id], Rva(*rva));
        }
    }

    // Written, read, and written again: nothing is lost.
    let text = whole.to_json().unwrap();
    assert_eq!(IdTable::from_json(&text).unwrap(), whole);
    let (tolerant, report) = IdTable::from_json_tolerant(&text).unwrap();
    assert_eq!(tolerant, whole);
    assert!(report.is_clean(), "{report:?}");
}

#[test]
fn only_a_table_that_names_a_dll_needs_the_newer_reader() {
    let before = IdTable::from_json(sample_table_json()).unwrap();
    let text = before.to_json().unwrap();
    assert!(!text.contains("min_reader") && !text.contains("module"));
    let v: Value = serde_json::from_str(&table().to_json().unwrap()).unwrap();
    assert_eq!(v["min_reader"], 3);
}

#[test]
fn a_part_cannot_take_over_an_id_of_another_file() {
    let whole = table();
    let mut part = whole.part(DLL);
    part.ids.insert(
        "player.apply_damage".to_owned(),
        whole.ids["player.apply_damage"].clone(),
    );
    let why = whole.with_part(DLL, part).unwrap_err().to_string();
    assert!(why.contains("already in the EXE"), "{why}");
}

#[test]
fn names_and_builds_that_do_not_fit_are_refused() {
    for name in [
        "Game.dll",
        "bin/game.dll",
        "bin\\game.dll",
        "game.exe",
        ".dll",
        "",
    ] {
        let mut t = table_json();
        t["ids"]["world.spawn_item"]["module"] = json!(name);
        assert!(refused(&t).contains("file name of a DLL"), "{name}");
        // The tolerant reader leaves the ID out and does not look for it in the EXE.
        let (read, _) = IdTable::from_json_tolerant(&t.to_string()).unwrap();
        assert!(!read.ids.contains_key("world.spawn_item"), "{name}");
    }

    let of = |id: &str| json!({ "exe_version": "", "offsets": { id: "0x1100" } });
    let mut t = table_json();
    t["builds"] = json!({ SHA: of("world.spawn_item") });
    let why = refused(&t);
    assert!(why.contains("a build of the EXE"), "{why}");
    let (read, _) = IdTable::from_json_tolerant(&t.to_string()).unwrap();
    assert!(read.builds[SHA].offsets.is_empty());

    let mut t = table_json();
    t["module_builds"] = json!({ DLL: { SHA: of("player.apply_damage") } });
    let why = refused(&t);
    assert!(why.contains("is in the EXE"), "{why}");
    let (read, _) = IdTable::from_json_tolerant(&t.to_string()).unwrap();
    assert!(read.module_builds[DLL][SHA].offsets.is_empty());
}

#[test]
fn a_held_id_of_a_dll_stays_held() {
    let mut t = table_json();
    t["module_builds"] =
        json!({ DLL: { SHA: { "exe_version": "", "offsets": {}, "held": ["world.spawn_item"] } } });
    let game = sample_game(0, false, false).builder.build_file();
    let image = PeImage::from_file_bytes(&game).unwrap();
    let (read, _) = IdTable::from_json_tolerant(&t.to_string()).unwrap();
    let options = ResolveOptions::default();
    let on = |sha| resolve(&read.part(DLL), sha, &image, &options);
    assert!(on(SHA).failed.contains_key("world.spawn_item"));
    assert!(on(SHA_B).resolved.contains_key("world.spawn_item"));
}
