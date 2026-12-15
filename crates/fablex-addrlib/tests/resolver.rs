//! Resolver tests against synthetic PE fixtures (no game binaries involved).

use fablex_addrlib::resolver::{missing_ids, scan_id};
use fablex_addrlib::testing::{
    sample_game, sample_table_json, section_rva, Blob, PeBuilder, SCN_CODE, SCN_RDATA,
};
use fablex_addrlib::{
    resolve, AddrlibError, IdTable, PeImage, ResolveOptions, ResolvedSource, Rva, SigError,
    Signature,
};

const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn table() -> IdTable {
    IdTable::from_json(sample_table_json()).expect("sample table is valid")
}

fn expect_all(res: &fablex_addrlib::Resolution, expected: &[(&str, u32)]) {
    assert!(
        res.failed.is_empty(),
        "unexpected failures: {:#?}",
        res.failed
    );
    for (id, rva) in expected {
        assert_eq!(res.rva(id), Some(Rva(*rva)), "wrong RVA for {id}");
    }
}

#[test]
fn unknown_build_scans_every_signature_kind_in_file_layout() {
    let game = sample_game(0, false, false);
    let bytes = game.builder.build_file();
    let image = PeImage::from_file_bytes(&bytes).unwrap();
    let res = resolve(&table(), SHA_A, &image, &ResolveOptions::default());
    assert!(!res.known_build);
    expect_all(&res, &game.expected);
    assert_eq!(
        res.resolved["player.apply_damage"].source,
        ResolvedSource::Scan { signature: 0 }
    );
}

#[test]
fn mapped_layout_resolves_identically() {
    let game = sample_game(0x40, false, false);
    let bytes = game.builder.build_mapped();
    let image = PeImage::from_mapped(&bytes, fablex_addrlib::testing::DEFAULT_IMAGE_BASE).unwrap();
    let res = resolve(&table(), SHA_A, &image, &ResolveOptions::default());
    expect_all(&res, &game.expected);
}

#[test]
fn mapped_layout_with_relocated_base_follows_vtable_pointers() {
    // Simulate ASLR: the loader relocates absolute pointers to the real base.
    let base = 0x7FF6_1000_0000u64;
    let mut text = Blob::code(section_rva(0), 0x200);
    let method = text.put(0x80, &[0x48, 0x83, 0xEC, 0x28, 0xC3]);
    let mut rdata = Blob::data(section_rva(1), 0x200);
    rdata.put_rtti_vtable(0x20, base, ".?AVRelocated@@", &[method]);
    let bytes = PeBuilder::new()
        .section(".text", SCN_CODE, text.bytes)
        .section(".rdata", SCN_RDATA, rdata.bytes)
        .build_mapped();
    let image = PeImage::from_mapped(&bytes, base).unwrap();
    let sig = Signature::VtableSlot {
        type_name: ".?AVRelocated@@".into(),
        slot: 0,
    };
    assert_eq!(sig.resolve(&image).unwrap(), Rva(method));
}

#[test]
fn known_build_uses_stored_offsets_without_scanning() {
    let game = sample_game(0, true, true); // signatures for two IDs are broken here
    let bytes = game.builder.build_file();
    let image = PeImage::from_file_bytes(&bytes).unwrap();
    let mut t = table();
    let mut build = fablex_addrlib::BuildEntry::default();
    for (id, rva) in &game.expected {
        build.offsets.insert((*id).to_owned(), Rva(*rva));
    }
    t.builds.insert(SHA_A.to_owned(), build);
    t.validate().unwrap();

    let res = resolve(
        &t,
        &SHA_A.to_uppercase(),
        &image,
        &ResolveOptions::default(),
    );
    assert!(res.known_build);
    expect_all(&res, &game.expected);
    assert!(res
        .resolved
        .values()
        .all(|r| r.source == ResolvedSource::Table));
}

#[test]
fn stale_stored_offset_falls_back_to_signatures() {
    let game = sample_game(0, false, false);
    let bytes = game.builder.build_file();
    let image = PeImage::from_file_bytes(&bytes).unwrap();
    let mut t = table();
    let mut build = fablex_addrlib::BuildEntry::default();
    // A function ID pointing into .rdata is rejected by the kind check.
    build
        .offsets
        .insert("player.get_health".into(), Rva(section_rva(1) + 4));
    t.builds.insert(SHA_A.to_owned(), build);

    let res = resolve(&t, SHA_A, &image, &ResolveOptions::default());
    expect_all(&res, &game.expected);
    assert_eq!(
        res.resolved["player.get_health"].source,
        ResolvedSource::Scan { signature: 0 }
    );
}

#[test]
fn first_signature_missing_falls_back_to_second() {
    let game = sample_game(0x10, true, false);
    let bytes = game.builder.build_file();
    let image = PeImage::from_file_bytes(&bytes).unwrap();
    let found = scan_id(&image, &table(), "player.apply_damage").unwrap();
    assert_eq!(found.source, ResolvedSource::Scan { signature: 1 });
    assert_eq!(found.rva, Rva(game.expected[0].1));
}

#[test]
fn ambiguous_pattern_is_rejected_with_every_match_reported() {
    let game = sample_game(0, false, true);
    let bytes = game.builder.build_file();
    let image = PeImage::from_file_bytes(&bytes).unwrap();
    let res = resolve(&table(), SHA_A, &image, &ResolveOptions::default());
    let failure = &res.failed["world.spawn_item"];
    assert_eq!(failure.attempts.len(), 1);
    assert!(failure.attempts[0].contains("FX-E303"), "{failure:?}");
    assert!(failure.attempts[0].contains("2 matches"), "{failure:?}");
    // Every other ID still resolves.
    assert_eq!(res.resolved.len(), 4);
    let wanted: Vec<String> = vec![
        "world.spawn_item".into(),
        "player.on_hit".into(),
        "world.spawn_item".into(),
    ];
    let missing = missing_ids(&res, &wanted);
    assert_eq!(missing, vec!["world.spawn_item"]);
}

#[test]
fn missing_pattern_reports_not_found() {
    let game = sample_game(0, false, false);
    let bytes = game.builder.build_file();
    let image = PeImage::from_file_bytes(&bytes).unwrap();
    let sig: Signature =
        serde_json::from_str(r#"{ "kind": "pattern", "pattern": "0F 0B 0F 0B 0F 0B" }"#).unwrap();
    assert!(matches!(
        sig.resolve(&image),
        Err(SigError::NotFound { .. })
    ));
}

#[test]
fn string_referenced_twice_is_ambiguous() {
    let mut text = Blob::code(section_rva(0), 0x200);
    let mut rdata = Blob::data(section_rva(1), 0x100);
    let s = rdata.put_cstr(0x10, "DoubleRef");
    text.put_lea_rcx(0x10, s);
    text.put_lea_rcx(0x80, s);
    let bytes = PeBuilder::new()
        .section(".text", SCN_CODE, text.bytes)
        .section(".rdata", SCN_RDATA, rdata.bytes)
        .build_file();
    let image = PeImage::from_file_bytes(&bytes).unwrap();
    let sig = Signature::StringRef {
        string: "DoubleRef".into(),
        offset: 0,
        rip: None,
    };
    match sig.resolve(&image) {
        Err(SigError::Ambiguous { rvas, .. }) => assert_eq!(rvas, vec![0x1010, 0x1080]),
        other => panic!("expected ambiguity, got {other:?}"),
    }
}

#[test]
fn string_must_be_a_whole_string_not_a_suffix() {
    let mut text = Blob::code(section_rva(0), 0x100);
    let mut rdata = Blob::data(section_rva(1), 0x100);
    let s = rdata.put_cstr(0x10, "NotApplyDamage");
    text.put_lea_rcx(0x10, s);
    let bytes = PeBuilder::new()
        .section(".text", SCN_CODE, text.bytes)
        .section(".rdata", SCN_RDATA, rdata.bytes)
        .build_file();
    let image = PeImage::from_file_bytes(&bytes).unwrap();
    let sig = Signature::StringRef {
        string: "ApplyDamage".into(),
        offset: 0,
        rip: None,
    };
    assert!(matches!(
        sig.resolve(&image),
        Err(SigError::NotFound { .. })
    ));
}

#[test]
fn unique_string_is_found_after_many_suffix_matches() {
    let mut text = Blob::code(section_rva(0), 0x100);
    let mut rdata = Blob::data(section_rva(1), 0x400);
    // Twelve strings ending in "ApplyDamage" come first; none may use up the scan.
    for i in 0..12 {
        rdata.put_cstr(0x10 + i * 0x20, &format!("Pre{i}ApplyDamage"));
    }
    let s = rdata.put_cstr(0x300, "ApplyDamage");
    let lea = text.put_lea_rcx(0x10, s);
    let bytes = PeBuilder::new()
        .section(".text", SCN_CODE, text.bytes)
        .section(".rdata", SCN_RDATA, rdata.bytes)
        .build_file();
    let image = PeImage::from_file_bytes(&bytes).unwrap();
    let sig = Signature::StringRef {
        string: "ApplyDamage".into(),
        offset: 0,
        rip: None,
    };
    assert_eq!(sig.resolve(&image).unwrap(), Rva(lea));
}

#[test]
fn oversized_vtable_slot_is_rejected_not_wrapped() {
    let sig = Signature::VtableSlot {
        type_name: ".?AVPlayer@@".into(),
        slot: u32::MAX,
    };
    assert!(sig.validate().unwrap_err().contains("exceeds"));

    // Even unvalidated, resolving must fail cleanly instead of overflowing.
    let base = 0x1_4000_0000;
    let mut text = Blob::code(section_rva(0), 0x100);
    let method = text.put(0x20, &[0xC3]);
    let mut rdata = Blob::data(section_rva(1), 0x200);
    rdata.put_rtti_vtable(0x20, base, ".?AVPlayer@@", &[method]);
    let bytes = PeBuilder::new()
        .image_base(base)
        .section(".text", SCN_CODE, text.bytes)
        .section(".rdata", SCN_RDATA, rdata.bytes)
        .build_file();
    let image = PeImage::from_file_bytes(&bytes).unwrap();
    assert!(matches!(
        sig.resolve(&image),
        Err(SigError::OutOfBounds { .. })
    ));
}

#[test]
fn function_id_landing_in_data_is_rejected() {
    let game = sample_game(0, false, false);
    let bytes = game.builder.build_file();
    let image = PeImage::from_file_bytes(&bytes).unwrap();
    let mut t = table();
    // Re-type the data global as a function: the scan result must be refused.
    t.ids.get_mut("world.player_singleton").unwrap().kind = fablex_addrlib::IdKind::Function;
    let failure = scan_id(&image, &t, "world.player_singleton").unwrap_err();
    assert!(failure
        .summary()
        .contains("not inside an executable section"));
}

#[test]
fn unknown_build_writes_cache_and_reuses_it() {
    let dir = tempfile::tempdir().unwrap();
    let opts = ResolveOptions {
        runtime_dir: Some(dir.path().to_path_buf()),
        ignore_cache: false,
    };
    let game = sample_game(0x20, false, true);
    let bytes = game.builder.build_file();
    let image = PeImage::from_file_bytes(&bytes).unwrap();
    let t = table();

    let first = resolve(&t, SHA_B, &image, &opts);
    let cache_path = dir.path().join("addrlib").join(format!("{SHA_B}.json"));
    assert!(cache_path.exists());
    let cache_text = std::fs::read_to_string(&cache_path).unwrap();
    assert!(
        cache_text.contains("world.spawn_item"),
        "failure cached too"
    );

    let second = resolve(&t, SHA_B, &image, &opts);
    assert_eq!(first.resolved.len(), second.resolved.len());
    assert!(second
        .resolved
        .values()
        .all(|r| r.source == ResolvedSource::Cache));
    assert!(second.failed["world.spawn_item"].attempts[0].starts_with("cached failure"));

    // Changing a signature changes the fingerprint and invalidates the cache
    // (descriptions do not: they never change what a scan finds).
    let mut edited = t.clone();
    edited.ids.get_mut("world.spawn_item").unwrap().signatures =
        vec![
            serde_json::from_str(r#"{ "kind": "pattern", "pattern": "48 8B C4 55 41 56 41" }"#)
                .unwrap(),
        ];
    edited.ids.get_mut("world.spawn_item").unwrap().description = "edited".into();
    let third = resolve(&edited, SHA_B, &image, &opts);
    assert!(third
        .resolved
        .values()
        .all(|r| matches!(r.source, ResolvedSource::Scan { .. })));
}

#[test]
fn known_build_caches_ids_it_had_to_scan() {
    let dir = tempfile::tempdir().unwrap();
    let opts = ResolveOptions {
        runtime_dir: Some(dir.path().to_path_buf()),
        ignore_cache: false,
    };
    // Known build with stored offsets for everything except the broken spawn_item.
    let game = sample_game(0, false, true);
    let bytes = game.builder.build_file();
    let image = PeImage::from_file_bytes(&bytes).unwrap();
    let mut t = table();
    let mut build = fablex_addrlib::BuildEntry::default();
    for (id, rva) in &game.expected {
        if *id != "world.spawn_item" {
            build.offsets.insert((*id).to_owned(), Rva(*rva));
        }
    }
    t.builds.insert(SHA_A.to_owned(), build);

    let first = resolve(&t, SHA_A, &image, &opts);
    assert!(first.known_build);
    assert!(first.failed.contains_key("world.spawn_item"));
    assert!(dir
        .path()
        .join("addrlib")
        .join(format!("{SHA_A}.json"))
        .exists());

    let second = resolve(&t, SHA_A, &image, &opts);
    assert!(second.failed["world.spawn_item"].attempts[0].starts_with("cached failure"));
    assert!(second
        .resolved
        .values()
        .all(|r| r.source == ResolvedSource::Table));
}

#[test]
fn table_validation_rejects_bad_input() {
    let base = sample_table_json();
    let cases = [
        (
            base.replace("\"format\": 1", "\"format\": 2"),
            "unsupported format",
        ),
        (
            base.replace("player.get_health", "Player.GetHealth"),
            "lowercase dotted",
        ),
        (
            base.replace("world.spawn_item", "spawn_item"),
            "lowercase dotted",
        ),
        (
            base.replace(
                "\"pattern\": \"48 8B C4 55 41 56 41 57\"",
                "\"pattern\": \"48 8B\"",
            ),
            "shorter than 5 bytes",
        ),
        (
            base.replace(
                "\"disp_at\": 1, \"insn_len\": 5",
                "\"disp_at\": 3, \"insn_len\": 5",
            ),
            "exceeds insn_len",
        ),
        (
            base.replace(
                "\"type_name\": \".?AVPlayerCharacter@@\"",
                "\"type_name\": \"PlayerCharacter\"",
            ),
            "decorated MSVC RTTI",
        ),
        (
            base.replace("\"table_version\": 1", "\"table_version\": 0"),
            "at least 1",
        ),
    ];
    for (text, needle) in cases {
        let err = IdTable::from_json(&text).unwrap_err().to_string();
        assert!(err.contains(needle), "expected '{needle}' in '{err}'");
    }

    let mut t = table();
    t.builds.insert("NOT-A-HASH".into(), Default::default());
    assert!(t.validate().unwrap_err().to_string().contains("SHA-256"));

    let mut t = table();
    let mut b = fablex_addrlib::BuildEntry::default();
    b.offsets.insert("nope.missing".into(), Rva(0x1000));
    t.builds.insert(SHA_A.into(), b);
    assert!(t.validate().unwrap_err().to_string().contains("unknown ID"));

    let mut t = table();
    t.ids
        .get_mut("world.spawn_item")
        .unwrap()
        .signatures
        .clear();
    assert!(t
        .validate()
        .unwrap_err()
        .to_string()
        .contains("at least one"));

    // Unknown fields are rejected so typos in signatures are caught.
    let typo = base.replace("\"offset\": 6", "\"ofset\": 6");
    assert!(matches!(
        IdTable::from_json(&typo),
        Err(AddrlibError::Json(_))
    ));
}

#[test]
fn table_round_trips_with_hex_rvas() {
    let mut t = table();
    let mut b = fablex_addrlib::BuildEntry {
        exe_version: "1.0.0.0".into(),
        steam_build_id: Some(42),
        ..Default::default()
    };
    b.offsets.insert("player.on_hit".into(), Rva(0x1A2B30));
    t.builds.insert(SHA_A.into(), b);
    let json = t.to_json().unwrap();
    assert!(json.contains("\"player.on_hit\": \"0x1A2B30\""));
    assert_eq!(IdTable::from_json(&json).unwrap(), t);
    assert_eq!(t.latest_build().unwrap().0, SHA_A);
}

#[test]
fn pe_parser_rejects_garbage() {
    assert!(PeImage::from_file_bytes(b"not a pe").is_err());
    let mut bytes = sample_game(0, false, false).builder.build_file();
    let fh = 0x84;
    bytes[fh] = 0x4C; // i386 machine
    bytes[fh + 1] = 0x01;
    assert!(PeImage::from_file_bytes(&bytes)
        .unwrap_err()
        .to_string()
        .contains("x64"));
    let bytes = sample_game(0, false, false).builder.build_file();
    assert!(
        PeImage::from_file_bytes(&bytes[..0x500]).is_err(),
        "truncated sections"
    );
}

#[test]
fn independent_projects_do_not_import_foreign_anchors_or_build_keys() {
    let mut local = table();
    let mut existing = fablex_addrlib::BuildEntry::default();
    existing
        .offsets
        .insert("player.apply_damage".into(), Rva(0x1010));
    local.builds.insert(SHA_B.into(), existing);
    let mut other = IdTable::new("another-game");
    let mut build = fablex_addrlib::BuildEntry::default();
    for key in ["other.menu", "other.score"] {
        other
            .ids
            .insert(key.into(), local.ids["player.apply_damage"].clone());
    }
    build.offsets.insert("other.menu".into(), Rva(0x1234));
    build.held.insert("other.score".into());
    other.builds.insert(SHA_A.into(), build);
    other.table_version = 42;
    other.validate().unwrap();
    let original = local.anchors();
    assert_ne!(original.anchors.len(), other.anchors().anchors.len());
    let projected = local.with_anchors(&other.anchors());
    projected.validate().unwrap();
    assert_eq!(projected.ids, local.ids);
    assert_eq!(projected.anchors().anchors, original.anchors);
    assert_eq!(projected, local);
    let mut wrong_kind = original.clone();
    wrong_kind.revision += 1;
    wrong_kind
        .anchors
        .get_mut("player.apply_damage")
        .unwrap()
        .kind = fablex_addrlib::IdKind::Data;
    assert_eq!(local.with_anchors(&wrong_kind), local);
    let mut regenerated = original;
    regenerated.revision += 1;
    regenerated.builds.insert(SHA_A.into(), Default::default());
    let updated = local.with_anchors(&regenerated);
    assert_eq!(updated.table_version, regenerated.revision);
    assert_eq!(updated.builds, regenerated.builds);
    assert_eq!(other.ids.len(), 2);
}

#[test]
fn strict_reader_accepts_supported_hold_marker_and_rejects_newer_levels() {
    let mut t = table();
    let mut build = fablex_addrlib::BuildEntry::default();
    build.held.insert("player.apply_damage".into());
    t.builds.insert(SHA_A.into(), build);
    let mut t = IdTable::from_json(&t.to_json().unwrap()).unwrap();
    t.builds.insert(SHA_B.into(), Default::default());
    let mut value: serde_json::Value = serde_json::from_str(&t.to_json().unwrap()).unwrap();
    assert_eq!(value["min_reader"], 2);
    assert_eq!(
        table().to_json().unwrap(),
        format!("{}\n", serde_json::to_string_pretty(&table()).unwrap())
    );
    assert_eq!(IdTable::from_json(&value.to_string()).unwrap(), t);
    assert_eq!(
        IdTable::from_json_tolerant(&value.to_string()).unwrap().0,
        t
    );
    for extra in [r#""format":1"#, r#""min_reader":2"#, r#""unknown":true"#] {
        let bad = format!("{{{extra},{}", &value.to_string()[1..]);
        assert!(IdTable::from_json(&bad).is_err(), "{extra}");
    }
    value["min_reader"] = serde_json::json!(fablex_addrlib::ID_TABLE_READER_LEVEL + 1);
    assert!(IdTable::from_json(&value.to_string()).is_err());
}
