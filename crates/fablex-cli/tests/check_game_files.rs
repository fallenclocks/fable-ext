//! `fablex check --game`: patches compared with the game's own files. The game here is made up.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use fablex_bxml::data_to_bxml_document;
use fablex_formats::archive::{build_synthetic_zip, SyntheticZipEntry};
use fablex_scene::{DataDocument, DataNode, TypedValue};
use serde_json::{json, Value};

/// A table with one sword, as the made-up game stores it.
fn items() -> Vec<u8> {
    let mut sword = DataNode::new("Weapon");
    sword
        .attributes
        .insert("id".into(), TypedValue::String("sword_iron".into()));
    sword
        .attributes
        .insert("damage".into(), TypedValue::I32(10));
    let mut root = DataNode::new("Items");
    root.children.push(sword);
    data_to_bxml_document(&DataDocument::new(root))
        .unwrap()
        .to_bytes()
        .unwrap()
}

fn put(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn add_manifest(mods: &Path, id: &str) {
    put(
        &mods.join(id).join("manifest.json"),
        json!({
            "schema_version": 1, "mod_id": id, "name": id, "version": "1.0.0",
            "author": "tests", "description": "A test mod."
        })
        .to_string(),
    );
}

fn add_patch(mods: &Path, id: &str, target: &str, selector: &str) {
    add_manifest(mods, id);
    put(
        &mods.join(id).join("patches/p.patch.json"),
        json!({
            "schema_version": 1, "target": target,
            "operations": [{ "op": "add", "path": selector, "value": 5 }]
        })
        .to_string(),
    );
}

struct Setup {
    _tmp: tempfile::TempDir,
    game: PathBuf,
    mods: PathBuf,
}

fn setup() -> Setup {
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path().join("Game");
    let mods = tmp.path().join("my_mods");
    put(&game.join("Media/Data/Items.bxml"), items());
    fs::create_dir_all(&mods).unwrap();
    Setup {
        _tmp: tmp,
        game,
        mods,
    }
}

impl Setup {
    fn check(&self, more: &[&str]) -> (Value, bool) {
        let out = Command::new(env!("CARGO_BIN_EXE_fablex"))
            .arg("check")
            .arg(&self.mods)
            .arg("--json")
            .args(more)
            .output()
            .unwrap();
        let report = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)));
        (report, out.status.success())
    }

    fn check_with_game(&self) -> Value {
        self.check(&["--game", self.game.to_str().unwrap()]).0
    }
}

/// `(code, mod)` of every diagnostic.
fn findings(report: &Value) -> Vec<(String, String)> {
    report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            let text = |v: &Value| v.as_str().unwrap().to_owned();
            (text(&d["code"]), text(&d["mods"][0]))
        })
        .collect()
}

fn one(code: &str, id: &str) -> Vec<(String, String)> {
    vec![(code.to_owned(), id.to_owned())]
}

const SWORD: &str = "Items/Weapon[@id='sword_iron']/@damage";
const TYPO: &str = "Items/Weapon[@id='sword_irom']/@damage";

#[test]
fn a_selector_that_matches_nothing_in_the_game_is_found_before_the_game_starts() {
    let s = setup();
    add_patch(&s.mods, "good", "Media/Data/Items.bxml", SWORD);
    add_patch(&s.mods, "typo", "Media/Data/Items.bxml", TYPO);

    let (without, _) = s.check(&[]);
    assert!(findings(&without).is_empty(), "{without:#}");
    assert!(without.get("game_files").is_none());

    let game = s.game.to_str().unwrap();
    let (report, ok) = s.check(&["--game", game]);
    assert_eq!(findings(&report), one("FX-W218", "typo"), "{report:#}");
    assert_eq!(
        report["game_files"],
        json!({ "found": ["Media/Data/Items.bxml"], "replaced": 0, "not_checked": [] })
    );
    assert!(ok, "a warning alone does not fail the check");
    assert!(!s.check(&["--game", game, "--strict"]).1);
}

#[test]
fn a_target_the_game_does_not_have_is_reported() {
    let s = setup();
    add_patch(&s.mods, "lost", "Media/Data/Itms.bxml", SWORD);
    let report = s.check_with_game();
    assert_eq!(findings(&report), one("FX-W217", "lost"), "{report:#}");
    assert_eq!(report["game_files"]["found"], json!([]));
}

#[test]
fn files_in_the_games_archives_are_compared_too() {
    let s = setup();
    fs::remove_file(s.game.join("Media/Data/Items.bxml")).unwrap();
    let bytes = items();
    let crc32 = !bytes.iter().fold(!0u32, |crc, &b| {
        (0..8).fold(crc ^ u32::from(b), |c, _| {
            (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg())
        })
    });
    let entry = SyntheticZipEntry {
        name: "Data/Items.bxml",
        method: 0,
        general_purpose_flags: 0,
        payload: &bytes,
        uncompressed_size: bytes.len() as u64,
        crc32,
    };
    put(
        &s.game.join("Media/Base.zip"),
        build_synthetic_zip(&[entry], "", false).unwrap(),
    );
    add_patch(&s.mods, "good", "Media/Data/Items.bxml", SWORD);
    add_patch(&s.mods, "typo", "Media/Data/Items.bxml", TYPO);
    let report = s.check_with_game();
    assert_eq!(findings(&report), one("FX-W218", "typo"), "{report:#}");
}

#[test]
fn installed_mods_do_not_count_as_the_games_files_and_nothing_is_written() {
    let s = setup();
    fs::remove_file(s.game.join("Media/Data/Items.bxml")).unwrap();
    put(
        &s.game
            .join("FableExtMods/other/assets/Media/Data/Items.bxml"),
        items(),
    );
    add_patch(&s.mods, "mine", "Media/Data/Items.bxml", SWORD);
    assert_eq!(findings(&s.check_with_game()), one("FX-W217", "mine"));
    assert!(!s.game.join("FableExtMods/_runtime").exists());
    assert!(!s.mods.join("_runtime").exists());
}

#[test]
fn a_database_patch_is_listed_as_not_compared() {
    let s = setup();
    add_patch(
        &s.mods,
        "db",
        "Media/Data/game.slt",
        "Items[@id='sword']/@damage",
    );
    let report = s.check_with_game();
    assert!(findings(&report).is_empty(), "{report:#}");
    assert_eq!(
        report["game_files"]["not_checked"][0]["path"],
        "Media/Data/game.slt"
    );
}

#[test]
fn a_replacement_file_the_game_does_not_have_is_reported() {
    let s = setup();
    put(&s.game.join("Media/Hero/coat.txt"), "game");
    add_manifest(&s.mods, "coats");
    let coats = s.mods.join("coats");
    for file in [
        "assets/media/hero/COAT.txt",
        "assets/Media/Heroes/coat.txt",
        "assets/Thumbs.db",
        "assets/Media/Hero/coat.unseen",
        "new_assets/hat.txt",
    ] {
        put(&coats.join(file), "mod");
    }
    // Replaces a file that `coats` adds.
    add_manifest(&s.mods, "hats");
    put(
        &s.mods.join("hats/assets/fablex_content/coats/hat.txt"),
        "mod",
    );

    let report = s.check_with_game();
    let wrong: Vec<&Value> = report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "FX-W219")
        .collect();
    assert_eq!(wrong.len(), 1, "{report:#}");
    assert!(wrong[0]["what"].as_str().unwrap().contains("Heroes"));
    let fix = wrong[0]["how_to_fix"].as_str().unwrap();
    assert!(
        fix.contains("media/hero/coat.txt") && fix.contains("new_assets/"),
        "{fix}"
    );
    assert_eq!(report["game_files"]["replaced"], 1);
    let skipped = report["game_files"]["not_checked"].as_array().unwrap();
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert_eq!(skipped[0]["path"], "Media/Hero/coat.unseen");

    let (without, _) = s.check(&[]);
    assert!(findings(&without).iter().all(|(code, _)| code != "FX-W219"));
}

#[test]
fn a_game_folder_that_does_not_exist_is_an_error() {
    let s = setup();
    let out = Command::new(env!("CARGO_BIN_EXE_fablex"))
        .arg("check")
        .arg(&s.mods)
        .args(["--game", "no_such_folder"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let message = String::from_utf8_lossy(&out.stderr);
    assert!(message.contains("no_such_folder"), "{message}");
}
