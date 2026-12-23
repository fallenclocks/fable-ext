//! Integration tests for PR 2 player UX and headless mod-manager CLI contracts:
//! - `fablex save backup | restore | recover`
//! - `fablex install | uninstall | update | mods`
//! - `--json` envelopes for `new`, `pack`, `dev`, `codegen`
//! - `fablex doctor` `fablex.prev.jsonl` fallback, modern DLL wrappers, and `.fablex.bak.<N>` filter

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::process::Command;

use fablex_scene::LoadOrderFile;
use fablex_sdk::{hash_file_sha256, CoSaveStore};
use serde_json::{json, Value};
use tempfile::TempDir;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

fn fablex_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_fablex"))
}

fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let f = File::create(path).unwrap();
    let mut z = ZipWriter::new(f);
    let opts = SimpleFileOptions::default();
    for (name, data) in entries {
        z.start_file(*name, opts).unwrap();
        z.write_all(data).unwrap();
    }
    z.finish().unwrap();
}

#[test]
fn save_backup_restore_and_recover_workflows() {
    let dir = TempDir::new().unwrap();
    let save_path = dir.path().join("slot1.sav");
    let cosave_path = dir.path().join("slot1.sav.fablex");
    fs::write(&save_path, b"game-save-v1").unwrap();

    let mut store = CoSaveStore::new();
    store.ensure_lineage();
    store.set_checkpoint(7);
    store.set_save_hash(Some(hash_file_sha256(&save_path).unwrap()));
    store
        .scoped_mut("oakvale_eco")
        .unwrap()
        .set("gold", b"500")
        .unwrap();
    store.save_to_file(&cosave_path).unwrap();

    // 1. `fablex save backup --include-save --json`
    let bak_dir = dir.path().join("backups");
    fs::create_dir_all(&bak_dir).unwrap();
    let bak_out = fablex_bin()
        .args([
            "save",
            "backup",
            cosave_path.to_str().unwrap(),
            "--out",
            bak_dir.to_str().unwrap(),
            "--include-save",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        bak_out.status.success(),
        "{}",
        String::from_utf8_lossy(&bak_out.stderr)
    );
    let bak_json: Value = serde_json::from_slice(&bak_out.stdout).unwrap();
    assert_eq!(bak_json["schema"], "fablex.save-backup/1");
    assert_eq!(bak_json["ok"], true);
    assert_eq!(bak_json["checkpoint"], 7);
    let backup_file = bak_json["backup"].as_str().unwrap().to_owned();
    assert!(Path::new(&backup_file).is_file());
    assert!(Path::new(bak_json["paired_save_backup"].as_str().unwrap()).is_file());

    // 2. Mutate the save file so hash mismatches; restore without --force must fail, with --force succeeds.
    fs::write(&save_path, b"game-save-v2-changed").unwrap();
    let restore_fail = fablex_bin()
        .args([
            "save",
            "restore",
            &backup_file,
            "--to",
            cosave_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!restore_fail.status.success());

    let restore_ok = fablex_bin()
        .args([
            "save",
            "restore",
            &backup_file,
            "--to",
            cosave_path.to_str().unwrap(),
            "--force",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        restore_ok.status.success(),
        "{}",
        String::from_utf8_lossy(&restore_ok.stderr)
    );
    let restore_json: Value = serde_json::from_slice(&restore_ok.stdout).unwrap();
    assert_eq!(restore_json["schema"], "fablex.save-restore/1");
    assert_eq!(restore_json["save_hash_status"], "mismatched_forced");
    assert!(restore_json["previous_backup"].as_str().is_some());

    // 3. `fablex save recover`: corrupt primary + rolling backup + stale .tmp.
    let rec_dir = dir.path().join("recover_slots");
    fs::create_dir_all(&rec_dir).unwrap();
    let primary = rec_dir.join("hero.sav.fablex");
    let rolling_bak = rec_dir.join("hero.sav.fablex.bak.1");
    let stale_tmp = rec_dir.join("hero.sav.fablex.tmp");
    store.save_to_file(&rolling_bak).unwrap();
    fs::write(&primary, b"CORRUPTED_BYTES").unwrap();
    fs::write(&stale_tmp, b"partial").unwrap();

    let dry = fablex_bin()
        .args(["save", "recover", rec_dir.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(dry.status.success());
    let dry_json: Value = serde_json::from_slice(&dry.stdout).unwrap();
    assert_eq!(dry_json["apply"], false);
    assert_eq!(dry_json["slots"][0]["status"], "corrupt_primary");
    assert!(stale_tmp.is_file(), "dry-run must not delete stale tmp");

    // An earlier damaged file stays.
    let earlier = rec_dir.join("hero.sav.fablex.corrupt");
    std::fs::write(&earlier, b"earlier").unwrap();
    let applied = fablex_bin()
        .args([
            "save",
            "recover",
            rec_dir.to_str().unwrap(),
            "--apply",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        applied.status.success(),
        "{}",
        String::from_utf8_lossy(&applied.stderr)
    );
    let app_json: Value = serde_json::from_slice(&applied.stdout).unwrap();
    assert_eq!(app_json["apply"], true);
    assert!(!stale_tmp.is_file(), "--apply removes stale .tmp");
    assert_eq!(std::fs::read(&earlier).unwrap(), b"earlier");
    assert!(rec_dir.join("hero.sav.2.fablex.corrupt").is_file());
    let restored_store = CoSaveStore::load_from_file(&primary).unwrap();
    assert_eq!(
        restored_store
            .scoped("oakvale_eco")
            .unwrap()
            .get("gold")
            .unwrap(),
        Some(b"500".as_slice())
    );
}

#[test]
fn install_uninstall_update_and_mods_json_contracts() {
    let dir = TempDir::new().unwrap();
    let mods_dir = dir.path().join("FableExtMods");
    fs::create_dir_all(mods_dir.join("_bin")).unwrap();

    // Seed bundled ID table v2 in _bin/
    fs::write(
        mods_dir.join("_bin").join("fablex-ids.bundled.json"),
        serde_json::to_string_pretty(&json!({
            "format": 1,
            "game": "fable",
            "table_version": 2,
            "ids": {},
            "builds": {}
        }))
        .unwrap(),
    )
    .unwrap();

    // 1. Refuse a mod ZIP that tries to smuggle version.dll or _bin/
    let bad_zip = dir.path().join("evil.zip");
    write_zip(
        &bad_zip,
        &[
            ("version.dll", b"MZ"),
            (
                "evil_mod/manifest.json",
                br#"{"schema_version":1,"mod_id":"evil_mod","name":"Evil","version":"1.0.0"}"#,
            ),
        ],
    );
    let bad_res = fablex_bin()
        .args([
            "install",
            bad_zip.to_str().unwrap(),
            "--mods-dir",
            mods_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!bad_res.status.success());

    // 2. Install base_lib from a wrapper-folder ZIP (dry-run, then real install)
    let base_zip = dir.path().join("base_lib.zip");
    write_zip(
        &base_zip,
        &[
            (
                "WrapperRelease/base_lib/manifest.json",
                br#"{"schema_version":1,"mod_id":"base_lib","name":"Base Lib","version":"1.0.0","nexus_mod_id":42}"#,
            ),
            (
                "WrapperRelease/base_lib/scripts/init.lua",
                b"fablex.log.info('base')",
            ),
        ],
    );
    let dry = fablex_bin()
        .args([
            "install",
            base_zip.to_str().unwrap(),
            "--mods-dir",
            mods_dir.to_str().unwrap(),
            "--dry-run",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(dry.status.success());
    let dry_json: Value = serde_json::from_slice(&dry.stdout).unwrap();
    assert_eq!(dry_json["dry_run"], true);
    assert!(!mods_dir.join("base_lib").exists());

    let inst1 = fablex_bin()
        .args([
            "install",
            base_zip.to_str().unwrap(),
            "--mods-dir",
            mods_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        inst1.status.success(),
        "{}",
        String::from_utf8_lossy(&inst1.stderr)
    );
    assert!(mods_dir.join("base_lib/manifest.json").is_file());

    // Re-installing without --force fails; with --force replaces cleanly.
    assert!(!fablex_bin()
        .args([
            "install",
            base_zip.to_str().unwrap(),
            "--mods-dir",
            mods_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap()
        .status
        .success());
    let inst_force = fablex_bin()
        .args([
            "install",
            base_zip.to_str().unwrap(),
            "--mods-dir",
            mods_dir.to_str().unwrap(),
            "--force",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(inst_force.status.success());
    let force_json: Value = serde_json::from_slice(&inst_force.stdout).unwrap();
    assert_eq!(force_json["installed"][0]["replaced"], true);

    // 3. Install child_mod (root manifest folder) that depends on base_lib
    let child_src = dir.path().join("child_src");
    fs::create_dir_all(child_src.join("scripts")).unwrap();
    fs::write(
        child_src.join("manifest.json"),
        serde_json::to_string_pretty(&json!({
            "schema_version": 1,
            "mod_id": "child_mod",
            "name": "Child Mod",
            "version": "0.5.0",
            "dependencies": { "base_lib": ">=1.0.0" }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(child_src.join("scripts/init.lua"), "fablex.log.info('c')").unwrap();
    let inst2 = fablex_bin()
        .args([
            "install",
            child_src.to_str().unwrap(),
            "--mods-dir",
            mods_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        inst2.status.success(),
        "{}",
        String::from_utf8_lossy(&inst2.stderr)
    );

    // 4. `fablex mods list | disable | enable | order`
    let list = fablex_bin()
        .args([
            "mods",
            "list",
            "--mods-dir",
            mods_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(list.status.success());
    let list_json: Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(list_json["total"], 2);
    assert_eq!(list_json["enabled"], 2);

    let dis = fablex_bin()
        .args([
            "mods",
            "disable",
            "base_lib",
            "--mods-dir",
            mods_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(dis.status.success());
    let dis_json: Value = serde_json::from_slice(&dis.stdout).unwrap();
    assert_eq!(dis_json["dependent_warnings"][0], "child_mod");
    let states = fablex_bin()
        .args([
            "mods",
            "list",
            "--mods-dir",
            mods_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    let states: Value = serde_json::from_slice(&states.stdout).unwrap();
    let entry = |id: &str| {
        let mods = states["mods"].as_array().unwrap();
        mods.iter().find(|m| m["mod_id"] == id).unwrap()
    };
    assert_eq!(entry("base_lib")["state"], "off");
    assert_eq!(entry("child_mod")["state"], "blocked");
    let reason = entry("child_mod")["reason"].as_str().unwrap();
    assert!(reason.contains("switched off"), "{reason}");

    let en = fablex_bin()
        .args([
            "mods",
            "enable",
            "base_lib",
            "--mods-dir",
            mods_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(en.status.success());

    let ord = fablex_bin()
        .args([
            "mods",
            "order",
            "--mods-dir",
            mods_dir.to_str().unwrap(),
            "--set",
            "base_lib,child_mod",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        ord.status.success(),
        "{}",
        String::from_utf8_lossy(&ord.stderr)
    );
    let lo_file = LoadOrderFile::from_file(&mods_dir.join("fablex_load_order.json"))
        .expect("fablex mods order must emit schema-valid LoadOrderFile");
    assert_eq!(lo_file.mods.len(), 2);
    assert_eq!(lo_file.mods[0].mod_id, "base_lib");
    assert_eq!(lo_file.mods[1].mod_id, "child_mod");

    // 5. `fablex update --catalog` (offline version comparison)
    let catalog_path = dir.path().join("catalog.json");
    fs::write(
        &catalog_path,
        serde_json::to_string_pretty(&json!({
            "id_table_version": 5,
            "mods": {
                "base_lib": { "version": "1.2.0", "download_url": "https://example.invalid/base_lib.zip" },
                "child_mod": { "version": "0.5.0" }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let upd = fablex_bin()
        .args([
            "update",
            "--mods-dir",
            mods_dir.to_str().unwrap(),
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(upd.status.success());
    let upd_json: Value = serde_json::from_slice(&upd.stdout).unwrap();
    assert_eq!(upd_json["offline"], true);
    assert_eq!(upd_json["id_table"]["installed_version"], 2);
    assert_eq!(upd_json["id_table"]["update_available"], true);
    assert_eq!(upd_json["updates_available"], 2);

    // An ID table download installs with the same command.
    let table_zip = dir.path().join("fablex-ids-1.zip");
    write_zip(
        &table_zip,
        &[(
            "FableExtMods/_bin/fablex-ids.json",
            br#"{"format":1,"game":"fable","table_version":5,"ids":{},"builds":{}}"#,
        )],
    );
    let table = fablex_bin()
        .args([
            "install",
            table_zip.to_str().unwrap(),
            "--mods-dir",
            mods_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    let table: Value = serde_json::from_slice(&table.stdout).unwrap();
    assert_eq!(table["id_table"]["table_version"], 5);
    assert!(mods_dir.join("_bin/fablex-ids.json").is_file());

    // 6. `fablex uninstall`: refuses when dependent exists unless --force; --purge-config cleans _config/<id>.toml
    fs::create_dir_all(mods_dir.join("_config")).unwrap();
    fs::write(mods_dir.join("_config/base_lib.toml"), "x = 1\n").unwrap();
    let uninst_blocked = fablex_bin()
        .args([
            "uninstall",
            "base_lib",
            "--mods-dir",
            mods_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!uninst_blocked.status.success());
    let blk_json: Value = serde_json::from_slice(&uninst_blocked.stdout).unwrap();
    assert_eq!(blk_json["ok"], false);
    assert_eq!(blk_json["dependents"][0], "child_mod");

    let uninst_force = fablex_bin()
        .args([
            "uninstall",
            "base_lib",
            "--mods-dir",
            mods_dir.to_str().unwrap(),
            "--force",
            "--purge-config",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(uninst_force.status.success());
    assert!(!mods_dir.join("base_lib").exists());
    assert!(!mods_dir.join("_config/base_lib.toml").exists());
}

#[test]
fn json_output_for_new_pack_dev_and_codegen() {
    let dir = TempDir::new().unwrap();

    // `fablex new --json`
    let new_out = fablex_bin()
        .args([
            "new",
            "demo_json",
            "--lang",
            "lua",
            "--dir",
            dir.path().to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        new_out.status.success(),
        "{}",
        String::from_utf8_lossy(&new_out.stderr)
    );
    let new_json: Value = serde_json::from_slice(&new_out.stdout).unwrap();
    assert_eq!(new_json["schema"], "fablex.new/1");
    assert_eq!(new_json["mod_id"], "demo_json");

    // `fablex pack --json`
    let mod_dir = dir.path().join("demo_json");
    let zip_out = dir.path().join("demo_json.zip");
    let pack_out = fablex_bin()
        .args([
            "pack",
            mod_dir.to_str().unwrap(),
            "--out",
            zip_out.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        pack_out.status.success(),
        "{}",
        String::from_utf8_lossy(&pack_out.stderr)
    );
    let pack_json: Value = serde_json::from_slice(&pack_out.stdout).unwrap();
    assert_eq!(pack_json["schema"], "fablex.pack/1");
    assert_eq!(pack_json["ok"], true);
    assert!(zip_out.is_file());

    // `fablex dev --once --json` and `--stop --json`
    let game_dir = dir.path().join("game");
    fs::create_dir_all(game_dir.join("FableExtMods")).unwrap();
    let dev_once = fablex_bin()
        .args([
            "dev",
            mod_dir.to_str().unwrap(),
            "--game",
            game_dir.to_str().unwrap(),
            "--once",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        dev_once.status.success(),
        "{}",
        String::from_utf8_lossy(&dev_once.stderr)
    );
    let dev_json: Value = serde_json::from_slice(&dev_once.stdout).unwrap();
    assert_eq!(dev_json["schema"], "fablex.dev/1");
    assert_eq!(dev_json["action"], "once");
    assert_eq!(dev_json["ok"], true);

    let dev_stop = fablex_bin()
        .args([
            "dev",
            mod_dir.to_str().unwrap(),
            "--game",
            game_dir.to_str().unwrap(),
            "--stop",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(dev_stop.status.success());
    let stop_json: Value = serde_json::from_slice(&dev_stop.stdout).unwrap();
    assert_eq!(stop_json["action"], "stop");

    // `fablex codegen --check --json`
    let cg_out = fablex_bin()
        .args(["codegen", "--check", "--json"])
        .output()
        .unwrap();
    assert!(
        cg_out.status.success(),
        "{}",
        String::from_utf8_lossy(&cg_out.stderr)
    );
    let cg_json: Value = serde_json::from_slice(&cg_out.stdout).unwrap();
    assert_eq!(cg_json["schema"], "fablex.codegen/1");
    assert_eq!(cg_json["mode"], "check");
    assert_eq!(cg_json["ok"], true);
}

#[test]
fn doctor_prev_log_fallback_and_modern_wrapper_detection() {
    let dir = TempDir::new().unwrap();
    let game = dir.path().join("Fable");
    let mods = game.join("FableExtMods");
    let logs = mods.join("_runtime/logs");
    fs::create_dir_all(&logs).unwrap();
    fs::write(game.join("Fable.exe"), b"MZ").unwrap();
    fs::write(game.join("optiscaler.dll"), b"MZ").unwrap();
    fs::write(game.join("specialk64.dll"), b"MZ").unwrap();
    // Leave fablex.jsonl empty and populate fablex.prev.jsonl
    fs::write(logs.join("fablex.jsonl"), "").unwrap();
    fs::write(
        logs.join("fablex.prev.jsonl"),
        concat!(
            "{\"code\":\"FX-I001\",\"level\":\"info\",\"message\":\"boot\"}\n",
            "{\"code\":\"FX-I003\",\"level\":\"info\",\"message\":\"stage1\"}\n",
            "{\"code\":\"FX-I004\",\"level\":\"info\",\"message\":\"world\"}\n"
        ),
    )
    .unwrap();

    let out = fablex_bin()
        .args([
            "doctor",
            "--game-dir",
            game.to_str().unwrap(),
            "--no-hash",
            "--read-only",
            "--json",
        ])
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let checks = report["checks"].as_array().unwrap();
    let logs_check = checks.iter().find(|c| c["id"] == "logs").unwrap();
    assert_eq!(logs_check["status"], "ok");
    let details = logs_check["details"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        details.contains("fablex.prev.jsonl"),
        "expected fallback detail naming fablex.prev.jsonl, got: {details}"
    );

    let wrappers_check = checks
        .iter()
        .find(|c| c["id"] == "other_wrappers")
        .expect("expected other_wrappers check for optiscaler.dll / specialk64.dll");
    let w_text = serde_json::to_string(wrappers_check).unwrap();
    assert!(w_text.contains("optiscaler.dll"), "{w_text}");
    assert!(w_text.contains("specialk64.dll"), "{w_text}");
}
