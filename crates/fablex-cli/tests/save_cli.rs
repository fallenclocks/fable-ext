//! Integration tests for `fablex save show|diff|verify|park` (`F-23`, `F-24`).

use std::fs;
use std::process::Command;

use fablex_sdk::{hash_file_sha256, CoSaveFolder, CoSaveStore};
use serde_json::Value;
use tempfile::TempDir;

fn fablex_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_fablex"))
}

#[test]
fn save_show_diff_verify_and_park_round_trip() {
    let dir = TempDir::new().unwrap();
    let save1 = dir.path().join("slot1.sav");
    let save2 = dir.path().join("slot2.sav");
    fs::write(&save1, b"save-slot-one").unwrap();
    fs::write(&save2, b"save-slot-two").unwrap();

    // Older co-save.
    let mut older = CoSaveStore::new();
    older.ensure_lineage();
    older.set_checkpoint(1);
    older.set_save_hash(Some(hash_file_sha256(&save1).unwrap()));
    older
        .scoped_mut("mod_a")
        .unwrap()
        .set("gold", b"100")
        .unwrap();
    older
        .scoped_mut("mod_a")
        .unwrap()
        .set("old_key", b"gone")
        .unwrap();
    older
        .scoped_mut("parked_mod")
        .unwrap()
        .set("stash", b"relic")
        .unwrap();
    older.set_mod_parked("parked_mod", true).unwrap();
    let cs1 = dir.path().join("slot1.fablex");
    older.save_to_file(&cs1).unwrap();

    // Newer co-save with journal enabled.
    let mut newer = older.clone();
    newer.set_checkpoint(2);
    newer.set_save_hash(Some(hash_file_sha256(&save2).unwrap()));
    newer.set_journal_enabled(true);
    newer.set_current_frame(120);
    newer
        .scoped_mut("mod_a")
        .unwrap()
        .set("gold", b"250")
        .unwrap();
    newer
        .scoped_mut("mod_a")
        .unwrap()
        .delete("old_key")
        .unwrap();
    newer.set_current_frame(121);
    newer
        .scoped_mut("mod_b")
        .unwrap()
        .set("quest_stage", b"3")
        .unwrap();
    let cs2 = dir.path().join("slot2.fablex");
    newer.save_to_file(&cs2).unwrap();

    // 1. `fablex save show --json`
    let show = fablex_bin()
        .args(["save", "show", cs2.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(
        show.status.success(),
        "{}",
        String::from_utf8_lossy(&show.stderr)
    );
    let show_json: Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(show_json["format_version"], 3);
    assert_eq!(show_json["checkpoint"], 2);
    assert_eq!(show_json["has_parked"], true);
    assert_eq!(show_json["has_journal"], true);
    assert_eq!(show_json["journal_entries"], 3);

    // 2. `fablex save diff` (text and JSON)
    let diff_text = fablex_bin()
        .args(["save", "diff", cs1.to_str().unwrap(), cs2.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(diff_text.status.success());
    let text_out = String::from_utf8_lossy(&diff_text.stdout);
    assert!(text_out.contains("mod_a"), "{text_out}");
    assert!(text_out.contains("gold"), "{text_out}");
    assert!(text_out.contains("old_key"), "{text_out}");
    assert!(text_out.contains("mod_b"), "{text_out}");

    let diff_json_out = fablex_bin()
        .args([
            "save",
            "diff",
            cs1.to_str().unwrap(),
            cs2.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(diff_json_out.status.success());
    let diff_json: Value = serde_json::from_slice(&diff_json_out.stdout).unwrap();
    assert_eq!(diff_json["mode"], "diff");
    assert_eq!(diff_json["mods"].as_array().unwrap().len(), 2);

    // 3. `fablex save diff` with missing older file falls back to the newer file's change journal (F-24)
    let missing = dir.path().join("does_not_exist.fablex");
    let journal_out = fablex_bin()
        .args([
            "save",
            "diff",
            missing.to_str().unwrap(),
            cs2.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(journal_out.status.success());
    let journal_json: Value = serde_json::from_slice(&journal_out.stdout).unwrap();
    assert_eq!(journal_json["mode"], "journal");
    assert_eq!(journal_json["journal"].as_array().unwrap().len(), 3);
    assert_eq!(journal_json["journal"][0]["mod_id"], "mod_a");
    assert_eq!(journal_json["journal"][0]["key"], "gold");
    assert_eq!(journal_json["journal"][0]["frame"], 120);

    // 4. `fablex save verify` matches paired save and fails mismatched save
    let verify_ok = fablex_bin()
        .args([
            "save",
            "verify",
            cs2.to_str().unwrap(),
            "--save",
            save2.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(verify_ok.status.success());
    let v_ok: Value = serde_json::from_slice(&verify_ok.stdout).unwrap();
    assert_eq!(v_ok["ok"], true);
    assert_eq!(v_ok["pairing_status"], "paired");

    let verify_bad = fablex_bin()
        .args([
            "save",
            "verify",
            cs2.to_str().unwrap(),
            "--save",
            save1.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!verify_bad.status.success());
    let v_bad: Value = serde_json::from_slice(&verify_bad.stdout).unwrap();
    assert_eq!(v_bad["ok"], false);
    assert_eq!(v_bad["pairing_status"], "hash_mismatch");

    // 5. `fablex save park --list` and `--drop parked_mod`
    let park_list = fablex_bin()
        .args(["save", "park", cs2.to_str().unwrap(), "--list", "--json"])
        .output()
        .unwrap();
    assert!(park_list.status.success());
    let p_list: Value = serde_json::from_slice(&park_list.stdout).unwrap();
    assert_eq!(p_list["parked"].as_array().unwrap().len(), 1);
    assert_eq!(p_list["parked"][0]["mod_id"], "parked_mod");

    let park_drop = fablex_bin()
        .args([
            "save",
            "park",
            cs2.to_str().unwrap(),
            "--drop",
            "parked_mod",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(park_drop.status.success());
    let p_drop: Value = serde_json::from_slice(&park_drop.stdout).unwrap();
    assert_eq!(p_drop["dropped_mod"], "parked_mod");
    assert_eq!(p_drop["dropped_entries"], 1);
    assert!(p_drop["parked"].as_array().unwrap().is_empty());

    let reloaded = CoSaveStore::load_from_file(&cs2).unwrap();
    assert!(!reloaded.is_mod_parked("parked_mod"));
    assert_eq!(
        reloaded.scoped("parked_mod").unwrap().get("stash").unwrap(),
        None
    );
}

/// The commands also take a game save, whose co-save is in `FableExtMods/_saves`.
#[test]
fn commands_find_the_cosave_of_a_game_save() {
    let dir = TempDir::new().unwrap();
    let mods = dir.path().join("FableExtMods");
    let save = dir.path().join("Saves/slot1.sav");
    fs::create_dir_all(save.parent().unwrap()).unwrap();
    fs::create_dir_all(&mods).unwrap();
    fs::write(&save, b"game save").unwrap();
    let folder = CoSaveFolder::new(&mods);
    folder.prepare(&save).unwrap();
    let mut store = CoSaveStore::new();
    store.set_save_hash(Some(hash_file_sha256(&save).unwrap()));
    let cosave = folder.cosave_path(&save);
    store.save_to_file(&cosave).unwrap();

    let run = |args: &[&str]| -> Value {
        let mut command = fablex_bin();
        let output = command.current_dir(dir.path()).args(args).output().unwrap();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{args:?}: {errors}");
        serde_json::from_slice(&output.stdout).unwrap()
    };
    // The game gave the save another name.
    let renamed = dir.path().join("Saves/slot2.sav");
    fs::rename(&save, &renamed).unwrap();
    let backup = run(&["save", "backup", "Saves/slot2.sav", "--json"]);
    let source = dir.path().join(backup["source"].as_str().unwrap());
    assert_eq!(
        fs::canonicalize(source).unwrap(),
        fs::canonicalize(&cosave).unwrap()
    );

    // `recover` looks into the subfolders of `_saves`.
    fs::rename(&renamed, &save).unwrap();
    let backup = run(&[
        "save",
        "backup",
        "Saves/slot1.sav",
        "--include-save",
        "--json",
    ]);
    assert!(backup["paired_save_backup"].is_string(), "{backup}");
    fs::write(&cosave, b"damaged").unwrap();
    let report = run(&[
        "save",
        "recover",
        "FableExtMods/_saves",
        "--apply",
        "--json",
    ]);
    assert_eq!(report["slots"][0]["status"], "corrupt_primary");
    assert_eq!(
        CoSaveStore::load_from_file(&cosave).unwrap().save_hash(),
        store.save_hash()
    );
}
