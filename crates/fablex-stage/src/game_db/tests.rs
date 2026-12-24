//! The layer on a real SQLite: FableExt's bundled one plays the game's. The "game" calls
//! [`Game::rows`], which steps through the layer just as the hooks do.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::path::Path;

use fablex_bridge_api::VPath;
use fablex_scene::{ModPatch, PatchDocument, PatchEngine, PatchPlan};
use rusqlite::ffi;
use rusqlite::types::Value;
use serde_json::{json, Value as Json};

use super::api::{Conn, SqliteApi};
use super::*;

const TARGET: &str = "data/game.slt";
const COST: &str = "Items[@Name='Sword']/@Cost";
const SCHEMA: &str = "
    CREATE TABLE Items (Id INTEGER PRIMARY KEY, Name TEXT NOT NULL UNIQUE COLLATE NOCASE,
        Cost INTEGER CHECK (Cost >= 0), Weight REAL, Shop INTEGER REFERENCES Shops (Id));
    CREATE TABLE Shops (Id INTEGER PRIMARY KEY, Town TEXT);
    CREATE TABLE Loose (Name TEXT, Value INTEGER);
    CREATE INDEX ItemsByCost ON Items (Cost);
    CREATE UNIQUE INDEX ItemsByShop ON Items (Shop, Name);
    INSERT INTO Shops VALUES (1, 'Bowerstone'), (2, 'Oakvale');
    INSERT INTO Items VALUES (10, 'Sword', 100, 2.5, 1), (11, 'Bow', 80, 1.0, 1),
        (12, 'Apple', 1, 0.1, 2);
    INSERT INTO Loose VALUES ('gone', 0), ('a', 1), ('b', 2);
    DELETE FROM Loose WHERE Name = 'gone';";

extern "C" {
    // Part of the bundled SQLite, but not of `rusqlite::ffi`.
    fn sqlite3_close_v2(db: Db) -> i32;
}

/// The bundled SQLite's functions, as `find_sqlite` gives them for a game.
fn api() -> SqliteApi {
    let find = |name: &str| {
        let function = match name {
            "step" => ffi::sqlite3_step as *const (),
            "exec" => ffi::sqlite3_exec as *const (),
            "close" => ffi::sqlite3_close as *const (),
            "close_v2" => sqlite3_close_v2 as *const (),
            "prepare_v2" => ffi::sqlite3_prepare_v2 as *const (),
            "finalize" => ffi::sqlite3_finalize as *const (),
            "reset" => ffi::sqlite3_reset as *const (),
            "errmsg" => ffi::sqlite3_errmsg as *const (),
            "changes" => ffi::sqlite3_changes as *const (),
            "get_autocommit" => ffi::sqlite3_get_autocommit as *const (),
            "db_mutex" => ffi::sqlite3_db_mutex as *const (),
            "db_handle" => ffi::sqlite3_db_handle as *const (),
            "next_stmt" => ffi::sqlite3_next_stmt as *const (),
            "sql" => ffi::sqlite3_sql as *const (),
            "stmt_busy" => ffi::sqlite3_stmt_busy as *const (),
            "stmt_readonly" => ffi::sqlite3_stmt_readonly as *const (),
            "column_count" => ffi::sqlite3_column_count as *const (),
            "column_type" => ffi::sqlite3_column_type as *const (),
            "column_int64" => ffi::sqlite3_column_int64 as *const (),
            "column_double" => ffi::sqlite3_column_double as *const (),
            "column_text" => ffi::sqlite3_column_text as *const (),
            "column_blob" => ffi::sqlite3_column_blob as *const (),
            "column_bytes" => ffi::sqlite3_column_bytes as *const (),
            "bind_int64" => ffi::sqlite3_bind_int64 as *const (),
            "bind_double" => ffi::sqlite3_bind_double as *const (),
            "bind_text" => ffi::sqlite3_bind_text as *const (),
            "bind_null" => ffi::sqlite3_bind_null as *const (),
            "mutex_enter" => ffi::sqlite3_mutex_enter as *const (),
            "mutex_leave" => ffi::sqlite3_mutex_leave as *const (),
            _ => return None,
        };
        Some(function as usize)
    };
    // SAFETY: Each name gives that function of the bundled library.
    unsafe { SqliteApi::from_lookup(&find) }.unwrap()
}

/// Plans of one patch per `(mod, operations)`, in load order.
fn plans(mods: &[(&str, Json)]) -> BTreeMap<VPath, PatchPlan> {
    let patches: Vec<ModPatch> = mods
        .iter()
        .map(|(id, ops)| ModPatch {
            mod_id: (*id).to_owned(),
            source_location: None,
            document: PatchDocument::from_json_value(
                json!({"schema_version": 1, "target": TARGET, "operations": ops}),
                id,
                None,
            )
            .unwrap(),
        })
        .collect();
    let loaded: BTreeSet<String> = patches.iter().map(|p| p.mod_id.clone()).collect();
    let target = patches[0].document.target.clone();
    let (plan, problems) = PatchEngine::plan(&target, &patches, &loaded, None);
    assert!(problems.is_empty(), "{problems:?}");
    BTreeMap::from([(target, plan)])
}

fn cost_250() -> BTreeMap<VPath, PatchPlan> {
    plans(&[("a", json!([{"op": "set", "path": COST, "value": 250}]))])
}

struct Game<'l> {
    layer: &'l Layer,
    db: Db,
}

struct Prepared<'g, 'l> {
    game: &'g Game<'l>,
    stmt: Stmt,
}

impl<'l> Game<'l> {
    fn open(layer: &'l Layer, path: &Path) -> Self {
        let name = CString::new(path.to_str().unwrap()).unwrap();
        let mut db = core::ptr::null_mut();
        // SAFETY: A valid name and a place for the result.
        let rc = unsafe { ffi::sqlite3_open(name.as_ptr(), &mut db) };
        assert_eq!(rc, 0);
        let game = Self {
            layer,
            db: db.cast(),
        };
        // As in a normal build of SQLite. The bundled one checks links between tables.
        game.exec("PRAGMA foreign_keys = OFF");
        game
    }

    /// A database file named `game.slt` in a new folder, opened by the game.
    fn new(layer: &'l Layer) -> (tempfile::TempDir, Self) {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("Data")).unwrap();
        let file = tmp.path().join("Data/Game.slt");
        rusqlite::Connection::open(&file)
            .unwrap()
            .execute_batch(SCHEMA)
            .unwrap();
        let game = Self::open(layer, &file);
        (tmp, game)
    }

    fn prepare(&self, sql: &str) -> Prepared<'_, 'l> {
        let mut stmt = core::ptr::null_mut();
        // SAFETY: `db` is open and `sql` is valid for its length.
        let rc = unsafe {
            ffi::sqlite3_prepare_v2(
                self.db.cast(),
                sql.as_ptr().cast(),
                sql.len() as i32,
                &mut stmt,
                core::ptr::null_mut(),
            )
        };
        assert_eq!(rc, 0, "{sql}");
        Prepared {
            game: self,
            stmt: stmt.cast(),
        }
    }

    fn rows(&self, sql: &str) -> String {
        self.prepare(sql).rows()
    }

    fn exec(&self, sql: &str) {
        let sql = CString::new(sql).unwrap();
        let null = core::ptr::null_mut;
        // SAFETY: `db` is open and `sql` is a C text.
        let rc = unsafe {
            self.layer
                .exec(self.db, sql.as_ptr(), null(), null(), core::ptr::null_mut())
        };
        assert_eq!(rc, 0, "{sql:?}");
    }

    /// What is really in the file or memory of the game, whatever the copy says.
    fn original(&self, sql: &str) -> Vec<Vec<Value>> {
        let api = api();
        // SAFETY: `db` is open and used by this thread alone.
        unsafe { Conn::new(&api, self.db) }.rows(sql, &[]).unwrap()
    }

    fn messages(&self) -> String {
        let events = self.layer.take_events();
        let lines = events.iter().map(|e| e.message.clone());
        lines.collect::<Vec<_>>().join("\n")
    }

    fn close(self) -> i32 {
        // SAFETY: `db` is open.
        unsafe { self.layer.close(self.db, false) }
    }
}

impl Prepared<'_, '_> {
    fn step(&self) -> i32 {
        // SAFETY: `stmt` is live.
        unsafe { self.game.layer.step(self.stmt) }
    }

    /// The first column of the current row.
    fn first(&self) -> i64 {
        // SAFETY: `stmt` stands on a row.
        unsafe { ffi::sqlite3_column_int64(self.stmt.cast(), 0) }
    }

    /// Every row from the start, as text: columns with `|`, rows with a space.
    fn rows(&self) -> String {
        let mut rows = Vec::new();
        // SAFETY: `stmt` is live, and each text is copied before the next step.
        unsafe {
            loop {
                match self.step() {
                    100 => {}
                    101 => break,
                    rc => panic!("step: {rc}"),
                }
                let count = ffi::sqlite3_column_count(self.stmt.cast());
                let cells = (0..count).map(|i| {
                    let cell = ffi::sqlite3_column_text(self.stmt.cast(), i);
                    api::text(cell.cast()).unwrap_or("NULL").to_owned()
                });
                rows.push(cells.collect::<Vec<_>>().join("|"));
            }
            ffi::sqlite3_reset(self.stmt.cast());
        }
        rows.join(" ")
    }
}

impl Drop for Prepared<'_, '_> {
    fn drop(&mut self) {
        // SAFETY: Prepared once, finalized once.
        unsafe { ffi::sqlite3_finalize(self.stmt.cast()) };
    }
}

fn layer(plans: &BTreeMap<VPath, PatchPlan>) -> Layer {
    let layer = Layer::new(api());
    layer.set_plans(plans);
    layer
}

const SWORD: &str = "SELECT Cost FROM Items WHERE Name = 'sword'";

#[test]
fn the_game_reads_the_new_value_and_the_file_stays_as_it_is() {
    let layer = layer(&cost_250());
    let (tmp, game) = Game::new(&layer);
    let file = tmp.path().join("Data/Game.slt");
    let before = std::fs::read(&file).unwrap();
    // A statement the game prepared earlier follows too, with the values bound to it.
    let kept = game.prepare("SELECT Cost FROM Items WHERE Id = ?1");
    // SAFETY: `kept` is live and not running.
    unsafe { ffi::sqlite3_bind_int64(kept.stmt.cast(), 1, 10) };
    assert_eq!(kept.rows(), "250");
    assert_eq!(game.rows(SWORD), "250");
    assert_eq!(
        game.rows("SELECT rowid, Name FROM Items ORDER BY Cost"),
        "12|Apple 11|Bow 10|Sword"
    );
    let indexed = "SELECT Name FROM Items INDEXED BY ItemsByCost WHERE Cost > 90";
    assert_eq!(game.rows(indexed), "Sword");
    assert_eq!(
        game.rows(
            "SELECT i.Cost, s.Town FROM Items i JOIN Shops s ON s.Id = i.Shop WHERE i.Id = 10"
        ),
        "250|Bowerstone"
    );
    let events = game.messages();
    assert!(
        events.contains("Changed 1 values in data/game.slt"),
        "{events}"
    );
    drop(kept);
    assert_eq!(game.close(), 0);
    assert_eq!(std::fs::read(&file).unwrap(), before);
}

#[test]
fn a_table_without_a_key_or_an_index_keeps_its_row_numbers() {
    let layer = layer(&plans(&[(
        "a",
        json!([{"op": "add", "path": "Loose[@Name='b']/@Value", "value": 5}]),
    )]));
    let (_tmp, game) = Game::new(&layer);
    assert_eq!(game.rows("SELECT rowid, * FROM Loose"), "2|a|1 3|b|7");
}

#[test]
fn several_mods_combine_and_one_that_does_not_fit_is_left_out() {
    let layer = layer(&plans(&[
        ("adds", json!([{"op": "add", "path": COST, "value": 50}])),
        (
            "lost",
            json!([{"op": "set", "path": "Items[@Name='Axe']/@Cost", "value": 1}]),
        ),
        (
            "doubles",
            json!([{"op": "multiply", "path": COST, "value": 2}]),
        ),
        (
            "removes",
            json!([{"op": "remove", "path": "Items[@Name='Bow']"}]),
        ),
    ]));
    let (_tmp, game) = Game::new(&layer);
    assert_eq!(game.rows(SWORD), "300");
    assert_eq!(game.rows("SELECT count(*) FROM Items"), "3");
    let events = layer.take_events();
    let skipped: Vec<&str> = events
        .iter()
        .filter(|e| e.code == Some("FX-W218"))
        .flat_map(|e| e.mods.iter().map(String::as_str))
        .collect();
    assert_eq!(skipped, ["removes", "lost"], "{events:?}");
}

#[test]
fn switching_off_gives_the_game_its_values_back() {
    let layer = layer(&cost_250());
    let (_tmp, game) = Game::new(&layer);
    let kept = game.prepare(SWORD);
    assert_eq!(kept.rows(), "250");
    layer.set_plans(&plans(&[(
        "a",
        json!([{"op": "set", "path": COST, "value": 7}]),
    )]));
    assert_eq!(kept.rows(), "7");
    layer.set_plans(&BTreeMap::new());
    assert_eq!(kept.rows(), "100");
    assert!(game
        .original("SELECT name FROM sqlite_temp_master")
        .is_empty());
}

#[test]
fn a_write_of_the_game_reaches_the_file() {
    for through_exec in [false, true] {
        let layer = layer(&cost_250());
        let (tmp, game) = Game::new(&layer);
        assert_eq!(game.rows(SWORD), "250");
        let write = "UPDATE Items SET Cost = Cost + 1 WHERE Name = 'Sword'";
        if through_exec {
            game.exec(write);
        } else {
            game.rows(write);
        }
        assert_eq!(game.rows(SWORD), "101");
        let events = game.messages();
        assert!(
            events.contains("The game writes to a database table"),
            "{events}"
        );
        let other = rusqlite::Connection::open(tmp.path().join("Data/Game.slt")).unwrap();
        let cost: i64 = other.query_row(SWORD, [], |r| r.get(0)).unwrap();
        assert_eq!(cost, 101);
        // The layer stays out of this connection from now on, also with other patches.
        layer.set_plans(&cost_250());
        assert_eq!(game.rows(SWORD), "101");
    }
}

#[test]
fn a_write_after_a_rollback_reaches_the_file_too() {
    let layer = layer(&cost_250());
    let (_tmp, game) = Game::new(&layer);
    assert_eq!(game.rows(SWORD), "250");
    game.exec("BEGIN");
    game.rows("DELETE FROM Items WHERE Name = 'Bow'");
    game.exec("ROLLBACK"); // Brings the removed copy back.
    game.rows("DELETE FROM Items WHERE Name = 'Apple'");
    assert_eq!(
        game.original("SELECT count(*) FROM main.Items"),
        [[Value::Integer(2)]]
    );
}

#[test]
fn it_waits_for_transactions_and_running_queries() {
    let layer = layer(&cost_250());
    let (_tmp, game) = Game::new(&layer);
    game.exec("BEGIN");
    assert_eq!(game.rows(SWORD), "100");
    game.exec("COMMIT");
    let running = game.prepare("SELECT Id FROM Shops");
    assert_eq!(running.step(), 100);
    assert_eq!(game.rows(SWORD), "100");
    assert_eq!(running.first(), 1);
    assert_eq!(running.step(), 100);
    assert_eq!(running.first(), 2);
    assert_eq!(running.step(), 101);
    assert_eq!(game.rows(SWORD), "250");
}

#[test]
fn a_query_that_already_runs_is_not_disturbed() {
    let layer = layer(&BTreeMap::new());
    let (_tmp, game) = Game::new(&layer);
    let all = game.prepare("SELECT Cost FROM Items ORDER BY Id");
    assert_eq!((all.step(), all.first()), (100, 100));
    layer.set_plans(&cost_250());
    assert_eq!((all.step(), all.first()), (100, 80));
    assert_eq!((all.step(), all.first()), (100, 1));
    assert_eq!(all.step(), 101);
    assert_eq!(all.rows(), "250 80 1");
}

#[test]
fn a_database_in_memory_is_known_by_its_tables() {
    let layer = layer(&cost_250());
    let game = Game::open(&layer, Path::new(":memory:"));
    game.exec("CREATE TABLE Other (Items)");
    game.exec(SCHEMA);
    game.rows("UPDATE Items SET Weight = 3 WHERE Id = 10");
    assert_eq!(
        game.rows("SELECT Cost, Weight FROM Items WHERE Id = 10"),
        "250|3.0"
    );
}

#[test]
fn another_database_with_the_same_table_is_left_alone() {
    let layer = layer(&cost_250());
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("save.db");
    rusqlite::Connection::open(&file)
        .unwrap()
        .execute_batch(SCHEMA)
        .unwrap();
    let game = Game::open(&layer, &file);
    assert_eq!(game.rows(SWORD), "100");
    assert!(game
        .original("SELECT name FROM sqlite_temp_master")
        .is_empty());
    assert_eq!(game.messages(), "");
}

#[test]
fn an_attached_database_is_changed_as_well() {
    let layer = layer(&cost_250());
    let (tmp, own) = Game::new(&layer);
    let game = Game::open(&layer, &tmp.path().join("other.db"));
    let file = tmp.path().join("Data/Game.slt");
    game.exec("CREATE TABLE Mine (Items)");
    game.rows("SELECT Items FROM Mine"); // Looked at, and not one of the patched databases.
    game.rows(&format!("ATTACH '{}' AS data", file.display()));
    assert_eq!(game.rows(SWORD), "250");
    game.rows("DETACH data");
    assert_eq!(own.close(), 0);
    assert!(game
        .original("SELECT name FROM sqlite_temp_master")
        .is_empty());
}

#[test]
fn a_new_connection_at_an_old_address_starts_fresh() {
    let layer = layer(&cost_250());
    let (tmp, game) = Game::new(&layer);
    let file = tmp.path().join("Data/Game.slt");
    assert_eq!(game.rows(SWORD), "250");
    // Closing fails while a statement is left, and the copy is still known then.
    let left = game.prepare(SWORD);
    // SAFETY: `db` is open.
    assert_eq!(unsafe { layer.close(game.db, false) }, 5);
    game.rows("UPDATE Items SET Cost = 5 WHERE Id = 10");
    assert_eq!(left.rows(), "5");
    drop(left);
    assert_eq!(game.close(), 0);
    for _ in 0..3 {
        let game = Game::open(&layer, &file);
        assert_eq!(game.rows(SWORD), "250");
        assert_eq!(game.close(), 0);
    }
}

#[test]
fn what_cannot_be_copied_is_refused_and_said() {
    for (schema, why) in [
        (
            "CREATE TABLE Items (Name TEXT PRIMARY KEY, Cost INTEGER) WITHOUT ROWID",
            "no row numbers",
        ),
        (
            "CREATE TABLE Items (Name TEXT, Cost INTEGER, RowId TEXT)",
            "a column named 'RowId'",
        ),
        (
            "CREATE VIEW Items AS SELECT 'Sword' AS Name, 100 AS Cost",
            "no table 'Items'",
        ),
        (
            "CREATE TABLE Items (Name TEXT, Cost INTEGER, Shop INTEGER REFERENCES Shops (Id))",
            "linked to other tables",
        ),
    ] {
        let layer = layer(&cost_250());
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("data")).unwrap();
        let file = tmp.path().join("data/game.slt");
        let db = rusqlite::Connection::open(&file).unwrap();
        db.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        db.execute_batch(schema).unwrap();
        if !schema.contains("VIEW") {
            db.execute("INSERT INTO Items (Name, Cost) VALUES ('Sword', 100)", [])
                .unwrap();
        }
        let game = Game::open(&layer, &file);
        if why.starts_with("linked") {
            game.exec("PRAGMA foreign_keys = ON");
        }
        let sword = "SELECT Cost FROM Items WHERE Name = 'Sword'";
        for _ in 0..200 {
            assert_eq!(game.rows(sword), "100");
        }
        let events = layer.take_events();
        assert_eq!(events.len(), 2, "{events:?}"); // The first attempt and the last.
        assert!(events[0].message.contains(why), "{events:?}");
        assert_eq!(events[0].mods, ["a"]);
    }
}

#[test]
fn a_value_that_breaks_a_rule_of_the_table_changes_nothing() {
    for value in [json!(-5), json!(250)] {
        let layer = layer(&plans(&[
            ("a", json!([{"op": "set", "path": COST, "value": value}])),
            (
                "b",
                json!([{"op": "set", "path": "Items[@Id='11']/@Name", "value": "SWORD"}]),
            ),
        ]));
        let (_tmp, game) = Game::new(&layer);
        assert_eq!(game.rows(SWORD), "100");
        assert!(game
            .original("SELECT name FROM sqlite_temp_master")
            .is_empty());
        let events = game.messages();
        assert!(events.contains("constraint failed"), "{events}");
    }
}

#[test]
fn the_games_own_temporary_table_is_kept() {
    let layer = layer(&cost_250());
    let (_tmp, game) = Game::new(&layer);
    game.exec("CREATE TEMP TABLE Mine (A); INSERT INTO Mine VALUES (4)");
    assert_eq!(game.rows(SWORD), "250");
    assert_eq!(game.rows("SELECT A FROM Mine"), "4");

    let game = Game::new(&layer);
    game.1
        .exec("CREATE TEMP TABLE Items (Name, Cost); INSERT INTO Items VALUES ('sword', 9)");
    assert_eq!(game.1.rows(SWORD), "9");
}

#[test]
fn views_and_full_names_are_reported() {
    let layer = layer(&cost_250());
    let (_tmp, game) = Game::new(&layer);
    game.exec("CREATE VIEW Cheap AS SELECT * FROM Items WHERE Cost < 200");
    assert_eq!(
        game.rows("SELECT Cost FROM main . \"Items\" WHERE Id = 10"),
        "100"
    );
    let events = game.messages();
    assert!(events.contains("through Cheap"), "{events}");
    assert!(events.contains("'main.Items' by its full name"), "{events}");
}

#[test]
fn computed_columns_fill_themselves() {
    let layer = layer(&cost_250());
    let game = Game::open(&layer, Path::new(":memory:"));
    game.exec(
        "CREATE TABLE Items (Name TEXT, Double INTEGER AS (Cost * 2) STORED, Cost INTEGER);
         INSERT INTO Items (Name, Cost) VALUES ('Sword', 100)",
    );
    assert_eq!(game.rows("SELECT * FROM Items"), "Sword|500|250");
}

#[test]
fn threads_that_share_a_connection_all_read_the_new_value() {
    struct Shared<'l>(Game<'l>);
    // SAFETY: SQLite was built with locks, and the connection is opened with them.
    unsafe impl Sync for Shared<'_> {}

    let layer = layer(&cost_250());
    let (_tmp, game) = Game::new(&layer);
    let shared = Shared(game);
    // SAFETY: `db` is open.
    assert!(!unsafe { ffi::sqlite3_db_mutex(shared.0.db.cast()) }.is_null());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let shared = &shared;
                // While another thread's query runs, the first reads can still be too early.
                for _ in 0..300 {
                    shared.0.rows(SWORD);
                }
                assert_eq!(shared.0.rows(SWORD), "250");
            });
        }
    });
}

#[test]
fn the_tables_are_listed_without_their_values() {
    let layer = Layer::new(api());
    layer.set_listing(true);
    let (_tmp, game) = Game::new(&layer);
    game.exec("CREATE TABLE Fixed (Key TEXT PRIMARY KEY, V) WITHOUT ROWID");
    game.rows("PRAGMA cache_size = 100"); // Not a query, so an encrypted file may have no key yet.
    assert_eq!(layer.databases(), (false, Vec::new()));
    game.rows("SELECT Town FROM Shops");
    let (new, databases) = layer.databases();
    assert!(new);
    assert_eq!(databases.len(), 1);
    assert_eq!(databases[0].target, "Game.slt");
    let tables = &databases[0].tables;
    let names: Vec<_> = tables
        .iter()
        .map(|t| (t.name.as_str(), t.last_row))
        .collect();
    let expected = [
        ("Fixed", None),
        ("Items", Some(12)),
        ("Loose", Some(3)),
        ("Shops", Some(2)),
    ];
    assert_eq!(names, expected);
    assert!(tables[0]
        .cannot_patch
        .as_ref()
        .unwrap()
        .contains("no row numbers"));
    let columns: Vec<_> = tables[1]
        .columns
        .iter()
        .map(|c| (&*c.name, &*c.declared))
        .collect();
    assert_eq!(
        columns[..3],
        [("Id", "INTEGER"), ("Name", "TEXT"), ("Cost", "INTEGER")]
    );
    let text = serde_json::to_string(&databases).unwrap();
    assert!(
        !text.contains("Sword") && !text.contains("Bowerstone"),
        "{text}"
    );
    game.rows("SELECT Town FROM Shops");
    assert!(!layer.databases().0);
}

#[test]
fn a_database_that_fills_later_is_listed_again() {
    let layer = Layer::new(api());
    layer.set_listing(true);
    layer.set_plans(&cost_250());
    let game = Game::open(&layer, Path::new(":memory:"));
    game.rows("SELECT 1");
    game.exec(SCHEMA);
    for _ in 0..4 {
        assert_eq!(game.rows(SWORD), "250");
    }
    let (_, databases) = layer.databases();
    assert_eq!(databases.len(), 1);
    assert_eq!(databases[0].tables.len(), 3, "{databases:?}");
    assert!(
        databases[0].tables.iter().all(|t| t.cannot_patch.is_none()),
        "{databases:?}"
    );
}

#[test]
fn a_list_that_is_switched_off_and_on_again_starts_over() {
    let layer = Layer::new(api());
    layer.set_listing(true);
    let (_tmp, game) = Game::new(&layer);
    game.rows("SELECT Town FROM Shops");
    let first = layer.databases();
    assert!(first.0);
    layer.set_listing(false);
    assert_eq!(layer.databases(), (false, Vec::new()));
    layer.set_listing(true);
    game.rows("SELECT Town FROM Shops");
    assert_eq!(layer.databases(), first);
}
