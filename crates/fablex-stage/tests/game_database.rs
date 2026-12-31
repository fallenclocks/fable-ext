//! `[database] live_patches` from start to finish. This test program plays the game: the SQLite
//! inside it is found and hooked like the one in a game's EXE, and `rusqlite` is the game's code.

use std::fs;
use std::path::Path;

use fablex_core::{boot_stage0, game_db, shutdown_runtime};
use rusqlite::Connection;

const SWORD: &str = "SELECT Cost FROM Items WHERE Name = 'Sword'";

fn cost(game: &Connection) -> i64 {
    game.query_row(SWORD, [], |row| row.get(0)).unwrap()
}

/// Starts FableExt with one mod that sets the sword's cost to 250, and returns its log.
fn start(mods: &Path, runtime: &str, settings: &str) -> String {
    let _ = fs::remove_dir_all(mods);
    fs::create_dir_all(mods.join("_config")).unwrap();
    fs::write(
        mods.join("_config/fablex.toml"),
        format!("[core]\nruntime = \"{runtime}\"\n[boot]\nstage1_fallback_seconds = 0\n{settings}"),
    )
    .unwrap();
    let patches = mods.join("prices/patches");
    fs::create_dir_all(&patches).unwrap();
    fs::write(
        mods.join("prices/manifest.json"),
        r#"{"schema_version": 1, "mod_id": "prices", "name": "Prices", "version": "1.0.0",
            "author": "Test", "description": "Test", "license": "MIT", "tiers": {}}"#,
    )
    .unwrap();
    fs::write(
        patches.join("sword.patch.json"),
        r#"{"schema_version": 1, "target": "Data/Game.slt", "operations": [
            {"op": "set", "path": "Items[@Name='Sword']/@Cost", "value": 250}]}"#,
    )
    .unwrap();
    boot_stage0(Some(mods)).unwrap();
    fs::read_to_string(mods.join("_runtime/logs/fablex.jsonl")).unwrap()
}

fn run() {
    let tmp = tempfile::tempdir().unwrap();
    let mods = tmp.path().join("FableExtMods");
    let file = tmp.path().join("Data/Game.slt");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let open = || Connection::open(&file).unwrap();
    open()
        .execute_batch(
            "CREATE TABLE Items (Id INTEGER PRIMARY KEY, Name TEXT, Cost INTEGER);
             INSERT INTO Items VALUES (1, 'Sword', 100), (2, 'Bow', 80);",
        )
        .unwrap();
    let original = fs::read(&file).unwrap();

    for runtime in ["sledgehammer", "fablex"] {
        // Off by default: the patch does nothing and nothing is searched.
        let log = start(&mods, runtime, "");
        assert!(log.contains("only change .bxml, .xml and .str"), "{log}");
        assert!(!log.contains("fablex-database"), "{log}");
        assert_eq!(cost(&open()), 100);
        shutdown_runtime();

        let on = "[database]\nlive_patches = true\nlist_tables = true\n";
        let log = start(
            &mods,
            runtime,
            &format!("{on}[safety]\nblock_game_hooks = true\n"),
        );
        assert!(log.contains("block_game_hooks`)"), "{log}");
        assert_eq!(cost(&open()), 100);
        shutdown_runtime();

        let early = open();
        let log = start(&mods, runtime, on);
        assert!(!log.contains("only change .bxml, .xml and .str"), "{log}");
        if cfg!(all(windows, target_arch = "x86_64")) {
            assert_eq!(cost(&early), 250, "{log}");
            let game = open();
            assert_eq!(cost(&game), 250);
            let mut all = game.prepare("SELECT Id, Cost FROM Items").unwrap();
            let rows = all.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
            let rows: Vec<(i64, i64)> = rows.map(Result::unwrap).collect();
            assert_eq!(rows, [(1, 250), (2, 80)]);
            let listed = game_db::write_tables(&mods).unwrap().unwrap();
            assert!(listed.message.starts_with("Listed 1 tables"), "{listed:?}");
            let tables = fs::read_to_string(mods.join(game_db::TABLES_FILE)).unwrap();
            assert!(
                tables.contains("\"Cost\"") && !tables.contains("Sword"),
                "{tables}"
            );
            let events = game_db::take_events();
            assert!(
                events
                    .iter()
                    .any(|e| e.message.starts_with("Changed 1 values")),
                "{events:?}"
            );
        } else {
            assert!(
                log.contains("FX-W217") && log.contains("found no SQLite"),
                "{log}"
            );
            assert_eq!(cost(&open()), 100);
        }
        drop(early);
        shutdown_runtime();
        assert_eq!(cost(&open()), 100, "the hooks are off after shutdown");
    }
    assert_eq!(fs::read(&file).unwrap(), original);
}

#[test]
fn a_patch_changes_what_the_game_reads_from_its_database() {
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
}
