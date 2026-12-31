//! `fablex names`: suggestions from the game's own files. The game and its names are made up.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use fablex_formats::bxml::{BxmlDocument, BxmlNode};
use fablex_formats::str_table::{StrEncoding, StrEntry, StrFormatKind, StrTable};
use serde_json::{json, Value};

const NAMES: &str = ".fablex/types/local/game_names.lua";

fn put(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn things(names: &[(&str, &str)]) -> Vec<u8> {
    let mut root = BxmlNode::new("Things");
    for (tag, name) in names {
        root = root.with_child(BxmlNode::new(*tag).with_attr("name", *name));
    }
    BxmlDocument::new(root).to_bytes().unwrap()
}

fn strings(entries: &[(&str, &str)]) -> Vec<u8> {
    let entries = entries
        .iter()
        .enumerate()
        .map(|(i, (key, value))| StrEntry {
            key_hash: i as u64,
            key: Some((*key).to_owned()),
            value: (*value).to_owned(),
        })
        .collect();
    StrTable {
        dialect: StrFormatKind::FstrUtf8,
        version: 1,
        entries,
    }
    .to_bytes(StrEncoding::Utf8)
    .unwrap()
}

fn database(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TABLE Stats (Id INTEGER, \"Key Name\" TEXT, Note TEXT);
         INSERT INTO Stats VALUES (1, 'Toughness', 'x'), (2, 'Charm', 'y'), (3, NULL, 'z');",
    )
    .unwrap();
}

struct Setup {
    _tmp: tempfile::TempDir,
    game: PathBuf,
    mod_dir: PathBuf,
}

impl Setup {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path().join("Game");
        let mod_dir = tmp.path().join("my-mod");
        put(
            &game.join("Media/Data/Things.bxml"),
            things(&[
                ("Thing", "OBJECT_RED_POTION"),
                ("Thing", "OBJECT_RedPotion"),
                ("Thing", "OBJECT_TIN_SWORD"),
                ("Thing", "OBJECT_\"quoted\""),
                ("Thing", "CREATURE_HEN"),
                ("Other", "OBJECT_NOT_THIS_TAG"),
            ]),
        );
        put(
            &game.join("Media/en/Quests.str"),
            strings(&[("Q_LostHen", "The Lost Hen"), ("MENU_OK", "OK")]),
        );
        // A mod's files are not the game's.
        put(
            &game.join("FableExtMods/other/assets/Media/Data/Things.bxml"),
            things(&[("Thing", "OBJECT_FROM_A_MOD")]),
        );
        database(&game.join("Media/Game.slt"));
        put(&mod_dir.join("manifest.json"), "{}");
        Self {
            _tmp: tmp,
            game,
            mod_dir,
        }
    }

    fn run(&self, args: &[&str]) -> (bool, String, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_fablex"))
            .args(["names", "--game", self.game.to_str().unwrap()])
            .args(args)
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    }

    fn with_rules(&self, rules: &Value) -> (bool, Value, String) {
        let file = self.mod_dir.with_file_name("rules.json");
        put(
            &file,
            json!({"schema_version": 1, "names": rules}).to_string(),
        );
        let (ok, out, err) = self.run(&[
            self.mod_dir.to_str().unwrap(),
            "--rules",
            file.to_str().unwrap(),
            "--json",
        ]);
        (ok, serde_json::from_str(&out).unwrap_or_default(), err)
    }

    fn names(&self) -> String {
        fs::read_to_string(self.mod_dir.join(NAMES)).unwrap()
    }
}

#[test]
fn names_from_every_kind_of_file_become_suggestions() {
    let s = Setup::new();
    let (ok, report, err) = s.with_rules(&json!([
        {"kind": "item", "file": "Data/Things.bxml", "tag": "Thing", "attribute": "name", "prefix": "OBJECT_"},
        {"kind": "template", "file": "Things.bxml", "tag": "Thing", "attribute": "name", "prefix": "CREATURE_"},
        {"kind": "quest", "file": "en/*.str", "prefix": "Q_"},
        {"kind": "stat", "file": "*.slt", "table": "stats", "column": "Key Name"},
    ]));
    assert!(ok, "{err}");
    assert_eq!(
        report["names"],
        json!({"items": 2, "templates": 1, "quests": 1, "stats": 2})
    );
    assert_eq!(report["skipped"], 1, "the name with quotes");
    assert_eq!(report["problems"], json!([]));

    let names = s.names();
    let suggestions: Vec<&str> = names.lines().filter(|l| !l.starts_with("--")).collect();
    assert_eq!(suggestions, [""; 4], "only comments and annotations");
    for line in [
        "---@alias FablexItemId string",
        "---| '\"fable:red_potion\"' # In the game's files: OBJECT_RED_POTION, OBJECT_RedPotion",
        "---| '\"fable:tin_sword\"' # In the game's files: OBJECT_TIN_SWORD",
        "---@alias FablexStatId string",
        "---| '\"fable:toughness\"' # In the game's files: Toughness",
        "---@alias FablexQuestId string",
        "---| '\"Q_LostHen\"'",
        "---@alias FablexTemplateId string",
        "---| '\"CREATURE_HEN\"'",
    ] {
        assert!(names.lines().any(|l| l == line), "{line}\nin\n{names}");
    }

    // Every type in the file is one that the Lua API uses.
    let api = fs::read_to_string(s.mod_dir.join(".fablex/types/fablex_api.lua")).unwrap();
    for ty in ["ItemId", "StatId", "QuestId", "TemplateId"] {
        assert!(
            api.contains(&format!("---@alias Fablex{ty} string\n")),
            "{ty}"
        );
        assert!(api.matches(&format!("Fablex{ty}")).count() > 1, "{ty}");
    }
}

#[test]
fn the_names_stay_out_of_git_and_the_game_is_not_changed() {
    let s = Setup::new();
    let before = fs::read_dir(&s.game).unwrap().count();
    let (ok, _, err) = s.with_rules(&json!([
        {"kind": "item", "file": "Things.bxml", "tag": "Thing", "attribute": "name"}
    ]));
    assert!(ok, "{err}");
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&s.mod_dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    let staged = git(&["ls-files"]);
    assert!(staged.contains("fablex_api.lua"), "{staged}");
    assert!(!staged.contains("local"), "{staged}");
    assert_eq!(fs::read_dir(&s.game).unwrap().count(), before);
    assert!(!s.game.join("FableExtMods/_runtime").exists());
}

#[test]
fn a_rule_that_finds_nothing_is_reported_and_old_names_are_kept() {
    let s = Setup::new();
    let good = json!({"kind": "item", "file": "Things.bxml", "tag": "Thing", "attribute": "name"});
    let bad = json!({"kind": "quest", "file": "Things.bxml", "tag": "Quest", "attribute": "name"});
    let (ok, report, _) = s.with_rules(&json!([good, bad]));
    assert!(ok);
    assert_eq!(
        report["problems"],
        json!([{"file": "Things.bxml", "reason": "no quests found with this rule"}])
    );
    let names = s.names();

    let (ok, report, _) = s.with_rules(&json!([bad]));
    assert!(!ok);
    assert_eq!(report["ok"], false);
    assert_eq!(s.names(), names);
}

#[test]
fn an_unreadable_file_is_named_and_the_others_still_count() {
    let s = Setup::new();
    put(&s.game.join("Dlc/Things.bxml"), b"not binary xml");
    put(&s.game.join("Dlc/Locked.slt"), [7u8; 64]);
    let (ok, report, _) = s.with_rules(&json!([
        {"kind": "item", "file": "Things.bxml", "tag": "Thing", "attribute": "name", "prefix": "OBJECT_"},
        {"kind": "stat", "file": "*.slt", "table": "Stats", "column": "Key Name"},
    ]));
    assert!(ok);
    assert_eq!(report["names"], json!({"items": 2, "stats": 2}));
    let files: Vec<&str> = report["problems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["file"].as_str().unwrap())
        .collect();
    assert_eq!(files, ["dlc/locked.slt", "dlc/things.bxml"]);
}

#[test]
fn find_shows_where_a_known_name_is() {
    let s = Setup::new();
    let (ok, out, err) = s.run(&["--find", "hen", "--json"]);
    assert!(ok, "{err}");
    let report: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        report["places"],
        json!([
            {"file": "media/data/things.bxml", "tag": "Thing", "attribute": "name",
             "count": 1, "examples": ["CREATURE_HEN"]},
            {"file": "media/en/quests.str",
             "count": 1, "examples": ["Q_LostHen = The Lost Hen"]},
        ])
    );
    let (ok, out, _) = s.run(&["--find", "tough"]);
    assert!(ok);
    assert!(out.contains("table Stats, column Key Name"), "{out}");
    let (ok, out, _) = s.run(&["--find", "no such thing"]);
    assert!(ok);
    assert!(out.contains("Not found"), "{out}");

    // Plain-text XML, with the name in an attribute or between two tags.
    put(
        &s.game.join("Ui/Names.xml"),
        b"<Names>\r\n <N id='007 agent'/><N>agent &amp; co</N></Names>",
    );
    let (ok, out, _) = s.run(&["--find", "agent"]);
    assert!(ok);
    for expected in ["007 agent", "agent & co", "_text"] {
        assert!(out.contains(expected), "{expected}: {out}");
    }

    // A game can have thousands of files that cannot be read, such as encrypted ones.
    for i in 0..30 {
        put(&s.game.join(format!("Ui/{i}.xml")), b"\x9E\x02");
    }
    let (ok, out, _) = s.run(&["--find", "tough"]);
    assert!(ok);
    assert!(
        out.contains("table Stats") && out.contains("20 more"),
        "{out}"
    );
}

#[test]
fn wrong_input_is_explained() {
    let s = Setup::new();
    let mod_dir = s.mod_dir.to_str().unwrap();
    // Nobody knows yet where the game keeps its names.
    let (ok, _, err) = s.run(&[mod_dir]);
    assert!(!ok);
    assert!(err.contains("--find") && err.contains("--rules"), "{err}");

    let (ok, _, err) = s.run(&[s.game.to_str().unwrap()]);
    assert!(!ok);
    assert!(err.contains("manifest.json"), "{err}");

    let (ok, _, err) = s.with_rules(&json!([{"kind": "item", "file": "a.bxml", "tag": "Thing"}]));
    assert!(!ok);
    assert!(err.contains("`attribute`"), "{err}");
    assert!(!s.mod_dir.join(".fablex").exists());
}
