//! A table published after this build shipped must still be usable for the parts this
//! build understands (synthetic fixtures only, no game binaries involved).

use fablex_addrlib::testing::{sample_game, sample_table_json};
use fablex_addrlib::{
    resolve, IdTable, PeImage, ResolveOptions, ResolvedSource, Rva, ID_TABLE_READER_LEVEL,
};
use serde_json::{json, Value};

const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn sample() -> Value {
    serde_json::from_str(sample_table_json()).unwrap()
}

/// The sample table with build `SHA_A` stored, as a later FableExt could publish it:
/// new keys, a new signature kind, a new ID kind, a new value type, and reader levels.
fn future_table(expected: &[(&str, u32)]) -> Value {
    let mut t = sample();
    t["generator"] = json!({ "tool": "fablex 9.9" });
    let offsets: serde_json::Map<String, Value> = expected
        .iter()
        .map(|(id, rva)| ((*id).to_owned(), json!(format!("{rva:#X}"))))
        .collect();
    t["builds"] = json!({ SHA_A: { "exe_version": "1.0.1.0", "depot": 7, "offsets": offsets } });
    let ids = t["ids"].as_object_mut().unwrap();

    // A key this build does not know, next to signatures it does.
    ids["player.apply_damage"]["domain"] = json!("cap.player");
    // One signature of a kind from the future; the pattern after it stays usable.
    ids["world.spawn_item"]["signatures"]
        .as_array_mut()
        .unwrap()
        .insert(0, json!({ "kind": "call_graph_role", "role": "spawner" }));
    // Only signatures this build cannot read: one unknown kind, one known kind with an
    // unknown field. The stored offset keeps the ID alive on SHA_A.
    ids["player.get_health"]["signatures"] = json!([
        { "kind": "call_graph_role", "role": "getter" },
        { "kind": "pattern", "pattern": "40 53 48 83 EC 20 E8", "nth": 2 }
    ]);
    // The same, with no stored offset anywhere: nothing can resolve it.
    ids.insert(
        "ui.open_menu".to_owned(),
        json!({ "kind": "function", "signatures": [{ "kind": "call_graph_role", "role": "ui" }] }),
    );
    // A kind of target from the future, with a stored offset.
    ids.insert(
        "world.weather_table".to_owned(),
        json!({ "kind": "tls_slot", "signatures": [{ "kind": "pattern", "pattern": "48 8B C4 55" }] }),
    );
    // An ID that says it needs a newer reader.
    ids.insert(
        "player.set_stamina".to_owned(),
        json!({
            "kind": "function",
            "min_reader": ID_TABLE_READER_LEVEL + 1,
            "icf_shared": true,
            "signatures": [{ "kind": "pattern", "pattern": "48 8B C4 55 41 56 41 57" }]
        }),
    );
    // A field whose value type this build does not have.
    ids.insert(
        "player.position".to_owned(),
        json!({
            "kind": "field_offset",
            "field": { "owner": "PlayerCharacter", "type": "vec3" },
            "signatures": [{ "kind": "field_disp", "pattern": "F3 0F 10 81 ?? ?? ?? ??", "disp_at": 4 }]
        }),
    );
    let stored = t["builds"][SHA_A]["offsets"].as_object_mut().unwrap();
    stored.insert("world.weather_table".to_owned(), json!("0x2000"));
    stored.insert("player.set_stamina".to_owned(), json!("0x1100"));
    stored.insert("never.defined".to_owned(), json!("0x1200"));
    stored.insert("player.on_hit".to_owned(), json!("not an rva"));
    t["builds"]["not-a-digest"] = json!({ "offsets": {} });
    t
}

#[test]
fn both_readers_agree_on_a_table_of_today() {
    let strict = IdTable::from_json(sample_table_json()).unwrap();
    let (tolerant, report) = IdTable::from_json_tolerant(sample_table_json()).unwrap();
    assert_eq!(strict, tolerant);
    assert!(report.is_clean(), "{report:#?}");
}

#[test]
fn a_table_from_the_future_is_read_for_the_parts_this_build_knows() {
    let game = sample_game(0, false, false);
    let text = future_table(&game.expected).to_string();

    // Today's strict reader refuses the whole file.
    assert!(IdTable::from_json(&text).is_err());

    let (table, report) = IdTable::from_json_tolerant(&text).unwrap();
    assert_eq!(
        table.ids.keys().map(String::as_str).collect::<Vec<_>>(),
        [
            "player.apply_damage",
            "player.get_health",
            "player.on_hit",
            "world.player_singleton",
            "world.spawn_item",
        ]
    );
    assert_eq!(table.ids["player.apply_damage"].signatures.len(), 2);
    assert_eq!(table.ids["world.spawn_item"].signatures.len(), 1);
    assert!(table.ids["player.get_health"].signatures.is_empty());

    assert_eq!(
        report
            .skipped_ids
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "player.position",
            "player.set_stamina",
            "ui.open_menu",
            "world.weather_table",
        ]
    );
    assert!(report.skipped_ids["player.set_stamina"].contains("needs a newer FableExt"));
    assert!(report.skipped_ids["ui.open_menu"].contains("no stored offset"));
    assert_eq!(report.dropped_signatures["player.get_health"].len(), 2);
    assert_eq!(report.dropped_signatures["world.spawn_item"].len(), 1);
    assert!(!report.dropped_signatures.contains_key("ui.open_menu"));
    assert!(report.skipped_builds.contains_key("not-a-digest"));
    // Offsets of IDs that were left out are dropped without a second report.
    let dropped = &report.dropped_offsets[SHA_A];
    assert_eq!(dropped.len(), 2, "{dropped:?}");
    assert!(dropped.iter().any(|d| d.starts_with("never.defined:")));
    assert!(dropped.iter().any(|d| d.starts_with("player.on_hit:")));
    for key in ["generator", "ids.*.domain", "builds.*.depot"] {
        assert!(report.ignored_keys.contains(key), "{key} not noted");
    }
    assert!(!table.builds[SHA_A]
        .offsets
        .contains_key("world.weather_table"));
}

#[test]
fn an_id_without_a_readable_signature_works_on_its_stored_build_and_nowhere_else() {
    let game = sample_game(0, false, false);
    let text = future_table(&game.expected).to_string();
    let (table, _) = IdTable::from_json_tolerant(&text).unwrap();
    let bytes = game.builder.build_file();
    let image = PeImage::from_file_bytes(&bytes).unwrap();
    let expected = game
        .expected
        .iter()
        .find(|(id, _)| *id == "player.get_health")
        .map(|(_, rva)| Rva(*rva))
        .unwrap();

    let known = resolve(&table, SHA_A, &image, &ResolveOptions::default());
    assert!(known.known_build);
    assert_eq!(known.rva("player.get_health"), Some(expected));
    assert_eq!(
        known.resolved["player.get_health"].source,
        ResolvedSource::Table
    );
    // Its offset in the file was unreadable, so the signature finds it instead.
    assert!(known.rva("player.on_hit").is_some());

    let unknown = resolve(&table, SHA_B, &image, &ResolveOptions::default());
    assert!(!unknown.known_build);
    assert!(unknown.rva("player.get_health").is_none());
    assert!(unknown.failed.contains_key("player.get_health"));
    // Everything this build can still locate by signature is found as before.
    assert!(unknown.rva("world.spawn_item").is_some());
}

#[test]
fn a_table_that_needs_a_newer_reader_is_refused_whole() {
    let mut t = sample();
    t["min_reader"] = json!(ID_TABLE_READER_LEVEL + 1);
    let err = IdTable::from_json_tolerant(&t.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("needs a newer FableExt"), "{err}");

    t["min_reader"] = json!("soon");
    assert!(IdTable::from_json_tolerant(&t.to_string()).is_err());
    t["min_reader"] = json!(ID_TABLE_READER_LEVEL);
    assert!(IdTable::from_json_tolerant(&t.to_string()).is_ok());
}

#[test]
fn what_the_tolerant_reader_still_refuses() {
    for (key, value) in [
        ("format", json!(2)),
        ("format", json!("1")),
        ("table_version", json!(0)),
        ("table_version", json!(-3)),
        ("game", json!(7)),
        ("ids", json!([])),
        ("builds", json!([])),
    ] {
        let mut t = sample();
        t[key] = value.clone();
        assert!(
            IdTable::from_json_tolerant(&t.to_string()).is_err(),
            "{key} = {value} was accepted"
        );
    }
    assert!(IdTable::from_json_tolerant("[]").is_err());
    assert!(IdTable::from_json_tolerant("{ not json").is_err());
}

/// Patch day withheld an ID on a build because its roads disagreed: both readers keep the
/// hold, a stored offset next to it is never used, and the ID does not resolve on that
/// build even though its signatures still find a place for it.
#[test]
fn a_held_id_never_resolves_on_its_build() {
    let game = sample_game(0, false, false);
    let mut t = future_table(&game.expected);
    t["builds"][SHA_A]["held"] = json!(["world.spawn_item", "player.get_health", "never.defined"]);
    t["builds"][SHA_A]["offsets"]["world.spawn_item"] = json!("0x100");
    let (table, report) = IdTable::from_json_tolerant(&t.to_string()).unwrap();
    let build = &table.builds[SHA_A];
    assert!(build.held.contains("world.spawn_item"));
    assert!(!build.offsets.contains_key("world.spawn_item"));
    assert!(!build.held.contains("never.defined"));
    assert!(report.dropped_offsets[SHA_A]
        .iter()
        .any(|d| d == "world.spawn_item: held on this build"));
    assert!(!report.ignored_keys.contains("builds.*.held"));

    let bytes = game.builder.build_file();
    let image = PeImage::from_file_bytes(&bytes).unwrap();
    let known = resolve(&table, SHA_A, &image, &ResolveOptions::default());
    assert!(known.rva("world.spawn_item").is_none());
    assert!(known.failed.contains_key("world.spawn_item"));
    assert!(known.rva("player.get_health").is_none());
    assert!(known.rva("player.apply_damage").is_some());
    // On any other build the hold does not apply.
    let other = resolve(&table, SHA_B, &image, &ResolveOptions::default());
    assert!(other.rva("world.spawn_item").is_some());

    // The strict reader round-trips a hold and refuses a contradictory one.
    let mut strict = sample();
    strict["builds"] = json!({ SHA_A: { "offsets": {}, "held": ["world.spawn_item"] } });
    let parsed = IdTable::from_json(&strict.to_string()).unwrap();
    assert_eq!(
        IdTable::from_json(&parsed.to_json().unwrap()).unwrap(),
        parsed
    );
    strict["builds"][SHA_A]["offsets"] = json!({ "world.spawn_item": "0x100" });
    assert!(IdTable::from_json(&strict.to_string()).is_err());
    // A list this build cannot read leaves out the build, never the hold.
    t["builds"][SHA_A]["held"] = json!("world.spawn_item");
    let (table, report) = IdTable::from_json_tolerant(&t.to_string()).unwrap();
    assert!(!table.builds.contains_key(SHA_A));
    assert!(report.skipped_builds.contains_key(SHA_A));
}

#[test]
fn prototype_and_success_return_round_trip_in_both_readers() {
    let mut t = sample();
    t["ids"]["player.apply_damage"]["prototype"] = json!({
        "args": ["ptr", "f32"],
        "return": "f32"
    });
    t["ids"]["player.get_health"]["prototype"] = json!({
        "args": ["ptr"],
        "ret": "int"
    });
    t["ids"]["player.get_health"]["success_return"] = json!("non_zero");

    let text = t.to_string();
    let strict = IdTable::from_json(&text).expect("strict parse");
    let (tolerant, report) = IdTable::from_json_tolerant(&text).expect("tolerant parse");
    assert!(report.skipped_ids.is_empty(), "{report:?}");
    assert!(report.ignored_keys.is_empty(), "{report:?}");
    assert_eq!(strict, tolerant);
    let dmg_proto = tolerant.ids["player.apply_damage"]
        .prototype
        .as_ref()
        .expect("damage prototype");
    assert_eq!(dmg_proto.args.len(), 2);
    assert_eq!(dmg_proto.ret, fablex_addrlib::ReturnType::F32);
    let hp_proto = tolerant.ids["player.get_health"]
        .prototype
        .as_ref()
        .expect("health prototype");
    assert_eq!(hp_proto.ret, fablex_addrlib::ReturnType::Int);
    assert_eq!(
        tolerant.ids["player.get_health"].success_return,
        Some(fablex_addrlib::SuccessReturn::NonZero)
    );
    let round = IdTable::from_json(&strict.to_json().unwrap()).unwrap();
    assert_eq!(round, strict);
}

#[test]
fn the_save_folder_is_read_and_a_wrong_one_is_reported() {
    let with = |folder: Value| {
        let mut table = sample();
        table["save_folder"] = folder;
        table.to_string()
    };
    let good = with(json!({ "path": r"%LOCALAPPDATA%\Game\Saves", "files": "*.sav" }));
    let table = IdTable::from_json(&good).unwrap();
    let folder = table.save_folder.as_ref().unwrap();
    assert_eq!(folder.path, r"%LOCALAPPDATA%\Game\Saves");
    assert_eq!(folder.files.as_deref(), Some("*.sav"));
    let written = serde_json::to_string(&table).unwrap();
    assert_eq!(IdTable::from_json(&written).unwrap(), table);
    let (tolerant, report) = IdTable::from_json_tolerant(&good).unwrap();
    assert_eq!(tolerant.save_folder, table.save_folder);
    assert!(!report.ignored_keys.contains("save_folder"));

    for wrong in [
        json!({ "path": "" }),
        json!({ "path": r"C:\Saves", "files": "" }),
        json!({ "path": r"C:\Saves", "files": r"slot\*.sav" }),
        json!({ "path": r"C:\Saves", "format": "wgs" }),
        json!(r"C:\Saves"),
    ] {
        let text = with(wrong);
        assert!(IdTable::from_json(&text).is_err(), "{text}");
        // A player keeps the rest of the table.
        let (table, report) = IdTable::from_json_tolerant(&text).unwrap();
        assert_eq!(table.save_folder, None);
        assert_eq!(
            table.ids.len(),
            IdTable::from_json(&sample().to_string()).unwrap().ids.len()
        );
        assert!(report.ignored_keys.contains("save_folder"), "{text}");
    }
}
