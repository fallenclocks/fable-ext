//! Regeneration diff tests on synthetic builds.

use fablex_addrlib::testing::{sample_game, sample_table_json};
use fablex_addrlib::{
    patch, regenerate, resolve, DiffStatus, IdTable, NewBuild, PatchOptions, PatchStatus, PeImage,
    ResolveOptions, Rva,
};

const OLD: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const NEW: &str = "2222222222222222222222222222222222222222222222222222222222222222";

fn build(sha: &str, steam: u64) -> NewBuild {
    NewBuild {
        exe_sha256: sha.into(),
        exe_version: format!("1.0.{steam}.0"),
        steam_build_id: Some(steam),
    }
}

#[test]
fn first_build_adds_everything_then_patch_moves_and_breaks() {
    let table = IdTable::from_json(sample_table_json()).unwrap();

    // Build 1: everything resolves and is "added".
    let v1 = sample_game(0, false, false);
    let v1_bytes = v1.builder.build_file();
    let (t1, r1) = regenerate(
        &table,
        &build(OLD, 100),
        &PeImage::from_file_bytes(&v1_bytes).unwrap(),
    )
    .unwrap();
    assert_eq!(r1.count(DiffStatus::Added), 5);
    assert!(!r1.has_broken());
    assert_eq!(r1.baseline_sha256, None);
    assert_eq!(t1.table_version, 2);
    assert_eq!(t1.builds[OLD].offsets.len(), 5);

    // Build 2: code shifted by 0x40 (everything in .text moves), spawn_item turns
    // ambiguous, the data global stays put.
    let v2 = sample_game(0x40, false, true);
    let v2_bytes = v2.builder.build_file();
    let (t2, r2) = regenerate(
        &t1,
        &build(NEW, 200),
        &PeImage::from_file_bytes(&v2_bytes).unwrap(),
    )
    .unwrap();
    assert_eq!(r2.baseline_sha256.as_deref(), Some(OLD));
    assert_eq!(r2.count(DiffStatus::Moved), 3, "{r2:#?}");
    assert_eq!(r2.count(DiffStatus::Unchanged), 1);
    assert_eq!(r2.count(DiffStatus::Broken), 1);
    assert!(r2.has_broken());
    assert_eq!(t2.table_version, 3);
    let new_offsets = &t2.builds[NEW].offsets;
    assert!(
        !new_offsets.contains_key("world.spawn_item"),
        "broken IDs are not stored"
    );
    assert_eq!(new_offsets["player.apply_damage"], Rva(v2.expected[0].1));
    assert_eq!(t2.builds[OLD], t1.builds[OLD], "old build kept");

    let broken = r2
        .entries
        .iter()
        .find(|e| e.status == DiffStatus::Broken)
        .unwrap();
    assert_eq!(broken.id, "world.spawn_item");
    assert!(broken.attempts[0].contains("FX-E303"));

    let md = r2.to_markdown();
    assert!(md.contains("**4 auto-resolved**"), "{md}");
    assert!(md.contains("**1 broken**"), "{md}");
    assert!(md.contains("### Broken anchors"), "{md}");

    // Rerunning on the same build is a no-op for the table version.
    let (t3, r3) = regenerate(
        &t2,
        &build(NEW, 200),
        &PeImage::from_file_bytes(&v2_bytes).unwrap(),
    )
    .unwrap();
    assert_eq!(t3.table_version, 3);
    assert_eq!(r3.baseline_sha256.as_deref(), Some(OLD));
}

#[test]
fn rejects_bad_hash() {
    let table = IdTable::from_json(sample_table_json()).unwrap();
    let bytes = sample_game(0, false, false).builder.build_file();
    let err = regenerate(
        &table,
        &build("nothex", 1),
        &PeImage::from_file_bytes(&bytes).unwrap(),
    )
    .unwrap_err();
    assert!(err.contains("SHA-256"));
}

/// The sample table, and a field that has only an offset on [`OLD`].
fn with_a_pinned_field() -> IdTable {
    let mut table: serde_json::Value = serde_json::from_str(sample_table_json()).unwrap();
    table["ids"]["hero.age"] = serde_json::json!({
        "kind": "field_offset", "signatures": [], "field": { "owner": "Hero", "type": "i32" },
    });
    table["builds"][OLD] = serde_json::json!({ "offsets": { "hero.age": "0x130" } });
    IdTable::from_json(&table.to_string()).unwrap()
}

#[test]
fn a_field_without_a_signature_keeps_its_offsets() {
    let game = sample_game(0, false, false).builder.build_file();
    let image = PeImage::from_file_bytes(&game).unwrap();
    let table = with_a_pinned_field();

    // The same build again: the scan cannot find it, and what is stored stays.
    let (same, report) = regenerate(&table, &build(OLD, 100), &image).unwrap();
    assert!(!report.has_broken(), "{report:#?}");
    assert_eq!(report.count(DiffStatus::Unchanged), 1);
    assert_eq!(same.builds[OLD].offsets["hero.age"], Rva(0x130));
    assert_eq!(same.builds[OLD].offsets.len(), 6);

    // A new build has no offset for it, and the old one keeps it.
    let (new, report) = regenerate(&same, &build(NEW, 200), &image).unwrap();
    let entry = report.entries.iter().find(|e| e.id == "hero.age").unwrap();
    assert_eq!(
        (entry.status, entry.old_rva),
        (DiffStatus::Broken, Some(Rva(0x130)))
    );
    assert!(entry.attempts[0].contains("no signature"));
    assert_eq!(new.builds[OLD], same.builds[OLD]);
    assert!(!new.builds[NEW].offsets.contains_key("hero.age"));

    let options = PatchOptions::default();
    let (patched, report) = patch(&same, &build(NEW, 200), &image, None, &options).unwrap();
    let entry = report.ids.iter().find(|e| e.id == "hero.age").unwrap();
    assert_eq!(entry.status, PatchStatus::Unresolved);
    assert_eq!(report.needs_attention, 1);
    assert_eq!(patched.builds[OLD], same.builds[OLD]);
}

#[test]
fn a_field_without_a_signature_works_on_listed_builds_only() {
    let game = sample_game(0, false, false).builder.build_file();
    let image = PeImage::from_file_bytes(&game).unwrap();
    let table = with_a_pinned_field();
    let options = ResolveOptions::default();
    let found = resolve(&table, OLD, &image, &options);
    assert_eq!(found.resolved["hero.age"].rva, Rva(0x130));
    let found = resolve(&table, NEW, &image, &options);
    assert!(found.failed["hero.age"].attempts[0].contains("no signature"));

    // Without any offset nothing could ever find it. A function always needs a signature.
    let mut none = table.clone();
    none.builds.clear();
    assert!(none.validate().is_err());
    let mut function = table;
    let id = "player.apply_damage";
    function.ids.get_mut(id).unwrap().signatures.clear();
    let build = function.builds.get_mut(OLD).unwrap();
    build.offsets.insert(id.to_owned(), Rva(0x1000));
    assert!(function.validate().is_err());
}
