//! Patches on the game's own files (`#388`): what happens when a patch does not fit.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use fablex_bridge_api::VPath;
use fablex_bxml::{bxml_to_data_document, check_mods_dir, data_to_bxml_document};
use fablex_formats::{encode_named_table, named_table_name, BxmlDocument, StrEntry, StrTable};
use fablex_scene::check::{GameOriginal, GameOriginals};
use fablex_scene::{
    DataDocument, DataNode, Diagnostic, ErrorCode, SceneCheckOptions, SceneCheckOutcome, TypedValue,
};
use serde_json::{json, Value};

const TARGET: &str = "Media/Data/Prices.bxml";

/// A game with one file, at every path.
#[derive(Debug)]
struct OneFile(Vec<u8>);

impl GameOriginals for OneFile {
    fn read(&self, _: &VPath) -> GameOriginal {
        GameOriginal::Found(self.0.clone())
    }
}

fn prices() -> Vec<u8> {
    let mut root = DataNode::new("Prices");
    root.attributes.insert("cost".into(), TypedValue::I32(100));
    data_to_bxml_document(&DataDocument::new(root))
        .unwrap()
        .to_bytes()
        .unwrap()
}

/// Mods load in the order of their IDs.
fn patch(mods: &Path, id: &str, file: &str, document: Value) {
    let dir = mods.join(id);
    fs::create_dir_all(dir.join("patches")).unwrap();
    fs::write(
        dir.join("manifest.json"),
        json!({
            "schema_version": 1, "mod_id": id, "name": id, "version": "1.0.0", "author": "Test",
            "abi_version": format!("{}.{}", fablex_abi::FABLEX_ABI_MAJOR, fablex_abi::FABLEX_ABI_MINOR),
        })
        .to_string(),
    )
    .unwrap();
    let mut full = json!({ "schema_version": 1, "target": TARGET });
    for (key, value) in document.as_object().unwrap() {
        full[key] = value.clone();
    }
    fs::write(dir.join("patches").join(file), full.to_string()).unwrap();
}

fn add(path: &str, value: i32) -> Value {
    json!({ "op": "add", "path": path, "value": value, "value_type": "i32" })
}

fn check(mods: &Path, original: Option<Vec<u8>>) -> SceneCheckOutcome {
    let options = SceneCheckOptions {
        originals: original.map(|bytes| Arc::new(OneFile(bytes)) as Arc<dyn GameOriginals>),
        ..SceneCheckOptions::default()
    };
    check_mods_dir(mods, &options)
}

fn with_code(outcome: &SceneCheckOutcome, code: ErrorCode) -> Vec<&Diagnostic> {
    let all = outcome.report.diagnostics.iter();
    all.filter(|d| d.code == code).collect()
}

fn cost(outcome: &SceneCheckOutcome) -> TypedValue {
    let bytes = &outcome.patched_originals[&VPath::new(TARGET).unwrap()];
    let table = bxml_to_data_document(&BxmlDocument::from_bytes(bytes).unwrap()).unwrap();
    table.root.attributes["cost"].clone()
}

const TEXTS: &str = "Media/Text/EN.str";
const COSTS: &str = "Media/Data/Costs.xml";

fn on(target: &str, operations: &Value) -> Value {
    json!({ "target": target, "operations": operations })
}

fn set(path: &str, text: &str) -> Value {
    json!({ "op": "set", "path": path, "value": text })
}

fn texts() -> Vec<u8> {
    let entry = |key: &str, key_hash, value: &str| StrEntry {
        key_hash,
        key: Some(key.into()),
        value: value.into(),
    };
    let entries = [
        entry("greet", 0x77, "Hello"),
        entry("bye", 0x11, "Farewell"),
    ];
    encode_named_table("EN", &entries).unwrap()
}

#[test]
fn a_named_text_table_keeps_its_hashes_when_patched() {
    let tmp = tempfile::tempdir().unwrap();
    let change = set("Strings/String[@id='bye']/@text", "So long, traveller");
    patch(
        tmp.path(),
        "mod_a",
        "t.patch.json",
        on(TEXTS, &json!([change])),
    );
    let outcome = check(tmp.path(), Some(texts()));
    assert!(
        outcome.report.diagnostics.is_empty(),
        "{:?}",
        outcome.report.diagnostics
    );
    let bytes = &outcome.patched_originals[&VPath::new(TEXTS).unwrap()];
    assert_eq!(named_table_name(bytes), Some("EN"));
    let table = StrTable::from_bytes(bytes).unwrap();
    let all: Vec<_> = table
        .entries
        .iter()
        .map(|e| (e.key.as_deref().unwrap(), e.key_hash, e.value.as_str()))
        .collect();
    assert_eq!(
        all,
        [
            ("greet", 0x77, "Hello"),
            ("bye", 0x11, "So long, traveller")
        ]
    );
}

#[test]
fn a_named_text_table_takes_no_new_keys() {
    let tmp = tempfile::tempdir().unwrap();
    let node = json!({ "tag": "String", "attrs": { "id": "new", "text": "x" } });
    let append = json!({ "op": "append", "path": "Strings", "value": node });
    patch(
        tmp.path(),
        "mod_a",
        "t.patch.json",
        on(TEXTS, &json!([append])),
    );
    let outcome = check(tmp.path(), Some(texts()));
    let all = &outcome.report.diagnostics;
    assert!(
        all.iter()
            .any(|d| format!("{d:?}").contains("cannot add new texts")),
        "{all:?}"
    );
    assert!(outcome.patched_originals.is_empty());
}

#[test]
fn an_xml_file_is_patched_in_the_form_it_has() {
    let tmp = tempfile::tempdir().unwrap();
    let change = json!([add("Prices/@cost", 5)]);
    patch(tmp.path(), "mod_a", "p.patch.json", on(COSTS, &change));
    let outcome = check(tmp.path(), Some(prices()));
    let bytes = &outcome.patched_originals[&VPath::new(COSTS).unwrap()];
    let table = bxml_to_data_document(&BxmlDocument::from_bytes(bytes).unwrap()).unwrap();
    assert_eq!(table.root.attributes["cost"], TypedValue::I32(105));

    let text = b"\r\n<Prices tax='1.50' cost='100' /> <!-- gold -->\r\n";
    let outcome = check(tmp.path(), Some(text.to_vec()));
    assert!(outcome.report.diagnostics.is_empty());
    assert_eq!(
        outcome.patched_originals[&VPath::new(COSTS).unwrap()],
        b"\r\n<Prices tax='1.50' cost='105' /> <!-- gold -->\r\n"
    );

    // A patch that changes nothing leaves the game's file alone.
    patch(
        tmp.path(),
        "mod_a",
        "p.patch.json",
        on(COSTS, &json!([add("Prices/@cost", 0)])),
    );
    let outcome = check(tmp.path(), Some(text.to_vec()));
    assert!(outcome.patched_originals.is_empty());
}

#[test]
fn a_text_xml_that_is_not_well_formed_is_left_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let change = json!([add("Prices/@cost", 5)]);
    patch(tmp.path(), "mod_a", "p.patch.json", on(COSTS, &change));
    let outcome = check(tmp.path(), Some(b"<Prices cost='1'>\n<Tax>".to_vec()));
    let without = with_code(&outcome, ErrorCode::FxW217);
    assert_eq!(without.len(), 1);
    assert!(
        without[0].what.contains("line 2: <Tax> has no end tag"),
        "{}",
        without[0].what
    );
    assert!(outcome.report.ok && outcome.patched_originals.is_empty());

    let outcome = check(tmp.path(), Some(b"\x9E\x02<A/>".to_vec()));
    let encrypted = with_code(&outcome, ErrorCode::FxW217);
    assert!(encrypted[0].what.contains("may be encrypted"));
}

#[test]
fn a_mods_own_text_xml_is_patched_by_later_mods() {
    let tmp = tempfile::tempdir().unwrap();
    let change = json!([add("Prices/Cost/@_text", 5)]);
    patch(tmp.path(), "mod_b", "p.patch.json", on(COSTS, &change));
    let asset = tmp.path().join("mod_a/assets").join(COSTS);
    // Any patch gives mod_a its manifest.
    patch(
        tmp.path(),
        "mod_a",
        "q.patch.json",
        json!({ "operations": change }),
    );
    fs::remove_file(tmp.path().join("mod_a/patches/q.patch.json")).unwrap();
    fs::create_dir_all(asset.parent().unwrap()).unwrap();
    fs::write(asset, "<Prices><Cost>10</Cost></Prices>").unwrap();
    let outcome = check(tmp.path(), None);
    assert!(outcome.report.ok, "{:?}", outcome.report.diagnostics);
    let layer = outcome.vfs.resolve(&VPath::new(COSTS).unwrap()).unwrap();
    let fablex_bridge_api::OverrideSource::InMemory { bytes, .. } = &layer.source else {
        panic!("not patched: {:?}", layer.source);
    };
    assert_eq!(&bytes[..], b"<Prices><Cost>15</Cost></Prices>");
}

#[test]
fn a_patch_that_builds_on_a_skipped_one_is_skipped_too() {
    let tmp = tempfile::tempdir().unwrap();
    let node = json!({ "tag": "Tax", "attrs": { "rate": 1 } });
    // The first patch adds <Tax>, but its second operation does not fit. Its cost change must
    // not be applied alone, and the patch of the next mod then has no <Tax>.
    patch(
        tmp.path(),
        "a_tax",
        "tax.patch.json",
        json!({ "operations": [
            { "op": "append", "path": "Prices", "value": node },
            add("Prices/@cost", 1000),
            add("Prices/Moved/@x", 1),
        ]}),
    );
    patch(
        tmp.path(),
        "b_more_tax",
        "more.patch.json",
        json!({ "operations": [add("Prices/Tax/@rate", 5)] }),
    );
    patch(
        tmp.path(),
        "c_cost",
        "cost.patch.json",
        json!({ "operations": [add("Prices/@cost", 5)] }),
    );
    let outcome = check(tmp.path(), Some(prices()));
    assert!(outcome.report.ok, "{:?}", outcome.report.diagnostics);
    let skipped = with_code(&outcome, ErrorCode::FxW218);
    let mods: Vec<_> = skipped.iter().map(|d| d.mods[0].as_str()).collect();
    assert_eq!(mods, ["a_tax", "b_more_tax"], "{skipped:?}");
    assert_eq!(cost(&outcome), TypedValue::I32(105));
}

#[test]
fn a_conflict_between_mods_is_still_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    for id in ["mod_a", "mod_b"] {
        patch(
            tmp.path(),
            id,
            "p.patch.json",
            json!({ "exclusive": true, "operations": [add("Prices/@cost", 1)] }),
        );
    }
    let outcome = check(tmp.path(), Some(prices()));
    assert_eq!(with_code(&outcome, ErrorCode::FxE209).len(), 1);
    assert!(with_code(&outcome, ErrorCode::FxW218).is_empty());
    assert!(outcome.patched_originals.is_empty());
}

#[test]
fn a_damaged_original_is_reported_and_left_alone() {
    let tmp = tempfile::tempdir().unwrap();
    patch(
        tmp.path(),
        "mod_a",
        "p.patch.json",
        json!({ "operations": [add("Prices/@cost", 1)] }),
    );
    let outcome = check(tmp.path(), Some(b"damaged".to_vec()));
    let without = with_code(&outcome, ErrorCode::FxW217);
    assert_eq!(without.len(), 1);
    assert!(
        without[0].what.contains("cannot be read"),
        "{}",
        without[0].what
    );
    assert!(outcome.report.ok && outcome.patched_originals.is_empty());

    // Without `--game`, `fablex check` has no game to look in, so it does not warn.
    assert!(with_code(&check(tmp.path(), None), ErrorCode::FxW217).is_empty());
}

#[test]
fn a_patch_that_is_switched_off_does_not_warn() {
    let tmp = tempfile::tempdir().unwrap();
    let mut only_with = add("Prices/@cost", 1);
    only_with["when"] = json!({ "mod_loaded": "not_installed" });
    patch(
        tmp.path(),
        "mod_a",
        "p.patch.json",
        json!({ "operations": [only_with] }),
    );
    let outcome = check(tmp.path(), Some(b"damaged".to_vec()));
    assert!(with_code(&outcome, ErrorCode::FxW217).is_empty());
}
