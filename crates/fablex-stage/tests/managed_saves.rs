//! `#391`: a game that keeps its saves in a managed folder. Every write gives the save a new
//! generated name, an index file says which name belongs to which slot, and the load and save
//! functions get a slot number instead of a path.
//!
//! Runs in its own test binary, because the runtime is one per process.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use fablex_abi::FablexStatus;
use fablex_addrlib::resolver::{Resolution, Resolved, ResolvedSource};
use fablex_addrlib::Rva;
use fablex_bridge_api::GameBuildInfo;
use fablex_core::addressing::{AddressingHost, HookBackend};
use fablex_core::lifecycle::{self, ID_LOAD_GAME, ID_SAVE_GAME, ID_WORLD_LOADED};
use fablex_core::{active_script_host, bootstrap_runtime_with_dir, shutdown_runtime, tick_runtime};

type Fn8 = extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64;

/// The file name pattern of this game's saves: 32 characters, unlike `containers.index`.
const SAVE_NAMES: &str = "????????????????????????????????";

/// The replacement of each hooked function. A hook stays until the game exits.
static HOOKS: Mutex<BTreeMap<usize, usize>> = Mutex::new(BTreeMap::new());

struct Hooks;

impl HookBackend for Hooks {
    fn create(&self, target: usize, detour: usize) -> Result<usize, String> {
        HOOKS.lock().unwrap().insert(target, detour);
        Ok(target)
    }
    fn enable(&self, _target: usize) -> Result<(), String> {
        Ok(())
    }
    fn disable(&self, _target: usize) -> Result<(), String> {
        Ok(())
    }
}

/// How the game's load function treats the save files.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum LoadStyle {
    /// Reads the one save before it returns.
    #[default]
    Direct,
    /// Returns first. Another part of the game reads the save later.
    Later,
    /// Also reads another save, to compare the two.
    ReadsTwo,
    /// Reads the save, and another one after it returned.
    ReadsAnotherLater,
}

/// The files of the made-up game.
#[derive(Default)]
struct Game {
    folder: PathBuf,
    /// File name per slot, as the index holds them.
    slots: BTreeMap<u64, String>,
    writes: u64,
    style: LoadStyle,
}

static GAME: Mutex<Game> = Mutex::new(Game {
    folder: PathBuf::new(),
    slots: BTreeMap::new(),
    writes: 0,
    style: LoadStyle::Direct,
});

fn game() -> MutexGuard<'static, Game> {
    GAME.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Game {
    /// The file hook sees each of these opens.
    fn read(&self, name: &str) -> Vec<u8> {
        let path = self.folder.join(name);
        fablex_bridge_api::level0_save_observer().observe_path(&path, false);
        fs::read(path).unwrap()
    }

    fn write(&self, name: &str, bytes: &[u8]) {
        let path = self.folder.join(name);
        fablex_bridge_api::level0_save_observer().observe_path(&path, true);
        fs::write(path, bytes).unwrap();
    }

    fn read_slot(&self, slot: u64) {
        self.read(&self.slots[&slot]);
    }

    fn write_slot(&mut self, slot: u64) {
        self.writes += 1;
        // Saves a few milliseconds apart can get the same file time on Windows.
        std::thread::sleep(std::time::Duration::from_millis(20));
        let name = format!("{:032X}", self.writes.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let world = format!("slot {slot}, write {}", self.writes);
        self.write(&name, world.as_bytes());
        if let Some(old) = self.slots.insert(slot, name) {
            fs::remove_file(self.folder.join(old)).unwrap();
        }
        let index: Vec<String> = self.slots.iter().map(|(s, n)| format!("{s}={n}")).collect();
        self.write("containers.index", index.join("\n").as_bytes());
    }
}

macro_rules! game_function {
    ($name:ident, |$slot:ident| $body:block) => {
        extern "C" fn $name(
            $slot: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            $body
            1
        }
    };
}

game_function!(save_game, |slot| {
    game().write_slot(slot);
});
game_function!(load_game, |slot| {
    let game = game();
    game.read("containers.index");
    if game.style != LoadStyle::Later {
        game.read_slot(slot);
    }
    if game.style == LoadStyle::ReadsTwo {
        game.read_slot(slot + 1);
    }
});
game_function!(world_loaded, |_unused| {});

/// One start of the game with FableExt.
struct Session;

impl Session {
    fn start(mods: &Path) -> Self {
        let _ = shutdown_runtime();
        let _ = lifecycle::drain_events();
        bootstrap_runtime_with_dir(Some(mods)).unwrap();

        // The table on disk names the save folder. The functions live in this test, so a
        // second host stands in for the part that finds and hooks them.
        let functions = [
            (ID_SAVE_GAME, save_game as Fn8),
            (ID_LOAD_GAME, load_game as Fn8),
            (ID_WORLD_LOADED, world_loaded as Fn8),
        ]
        .map(|(id, function)| (id, function as usize as u64));
        let base = functions.iter().map(|(_, address)| *address).min().unwrap();
        let resolved = functions.iter().map(|(id, address)| {
            let found = Resolved {
                rva: Rva((address - base).try_into().unwrap()),
                source: ResolvedSource::Table,
            };
            ((*id).to_owned(), found)
        });
        let ids = functions.map(|(id, _)| {
            (
                id,
                serde_json::json!({ "kind": "function", "signatures": [{ "kind": "pattern", "pattern": "48 83 EC 28 B0 05 C3" }] }),
            )
        });
        let table = serde_json::json!({
            "format": 1, "game": "test", "table_version": 1,
            "ids": BTreeMap::from(ids), "builds": {},
        });
        let host = AddressingHost::from_parts(
            Some(Resolution {
                exe_sha256: "0".repeat(64),
                known_build: true,
                table_version: 1,
                resolved: resolved.collect(),
                failed: BTreeMap::new(),
            }),
            base,
            GameBuildInfo::default(),
            Box::new(Hooks),
        )
        .with_table(fablex_addrlib::IdTable::from_json(&table.to_string()).unwrap());
        let report = lifecycle::bind(&host);
        assert_eq!(report.bound.len(), 3, "{report:?}");
        Self
    }

    fn call(&self, function: Fn8, slot: u64) {
        let detour = HOOKS.lock().unwrap()[&(function as usize)];
        #[allow(unsafe_code)]
        // SAFETY: `lifecycle::bind` gave this address as the replacement of a `Fn8`.
        let detour = unsafe { core::mem::transmute::<usize, Fn8>(detour) };
        assert_eq!(detour(slot, 0, 0, 0, 0, 0, 0, 0), 1);
    }

    /// A frame between two actions of the game.
    fn frame(&self) {
        assert_eq!(tick_runtime(1.0 / 60.0), FablexStatus::Ok);
    }

    fn save(&self, slot: u64) {
        self.call(save_game, slot);
        self.frame();
    }

    /// Loads `slot` and returns the gold that the mod had at that save (-1 without any).
    fn load(&self, slot: u64) -> i64 {
        self.call(load_game, slot);
        self.frame();
        let style = game().style;
        match style {
            LoadStyle::Later => game().read_slot(slot),
            LoadStyle::ReadsAnotherLater => game().read_slot(slot + 1),
            LoadStyle::Direct | LoadStyle::ReadsTwo => {}
        }
        self.call(world_loaded, 0);
        self.frame();
        self.lua("return GOLD").as_i64().unwrap()
    }

    fn set_gold(&self, gold: i64) {
        self.lua(&format!("GOLD = {gold}"));
    }

    fn lua(&self, code: &str) -> serde_json::Value {
        let host = active_script_host().unwrap();
        host.eval_json_in_mod("purse", "probe", code).unwrap()
    }
}

struct Install {
    dir: tempfile::TempDir,
}

impl Install {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mods = dir.path().join("FableExtMods");
        let saves = dir.path().join("wgs/000901F2_4C");
        fs::create_dir_all(mods.join("_bin")).unwrap();
        fs::create_dir_all(mods.join("purse/scripts")).unwrap();
        fs::create_dir_all(&saves).unwrap();
        let table = serde_json::json!({
            "format": 1, "game": "test", "table_version": 1, "ids": {}, "builds": {},
            "save_folder": { "path": dir.path().join("wgs"), "files": SAVE_NAMES },
        });
        fs::write(mods.join("_bin/fablex-ids.json"), table.to_string()).unwrap();
        let manifest = serde_json::json!({
            "schema_version": 1, "mod_id": "purse", "name": "Purse", "version": "1.0.0",
            "author": "Test", "tiers": { "scripts": ["scripts/main.lua"] },
        });
        fs::write(mods.join("purse/manifest.json"), manifest.to_string()).unwrap();
        fs::write(
            mods.join("purse/scripts/main.lua"),
            r#"
                GOLD = 0
                function on_save() fablex.cosave.set("gold", GOLD) end
                function on_load() GOLD = fablex.cosave.get("gold") or -1 end
                function on_world_ready() READY_WITH = GOLD end
            "#,
        )
        .unwrap();
        *game() = Game {
            folder: saves,
            ..Game::default()
        };
        Self { dir }
    }

    fn mods(&self) -> PathBuf {
        self.dir.path().join("FableExtMods")
    }

    fn start(&self) -> Session {
        Session::start(&self.mods())
    }

    /// Waits for a text in the log, which the runtime writes on a thread of its own.
    fn assert_logged(&self, text: &str) {
        let path = self.mods().join("_runtime/logs/fablex.jsonl");
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let log = fs::read_to_string(&path).unwrap();
            if log.contains(text) {
                return;
            }
            assert!(Instant::now() < deadline, "no {text:?} in the log:\n{log}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The game's folder holds the index and one file per slot, and nothing else.
    fn assert_only_game_files(&self) {
        let game = game();
        let mut expected: Vec<String> = game.slots.values().cloned().collect();
        expected.push("containers.index".to_owned());
        expected.sort();
        let entries = fs::read_dir(&game.folder).unwrap();
        let mut found: Vec<String> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        found.sort();
        assert_eq!(found, expected);
        assert_eq!(
            fs::read_dir(self.dir.path().join("wgs")).unwrap().count(),
            1
        );
    }
}

/// Two slots, 10 gold in slot 1 and 20 in slot 2.
fn install_with_two_saves() -> Install {
    let install = Install::new();
    let session = install.start();
    session.set_gold(10);
    session.save(1);
    session.set_gold(20);
    session.save(2);
    install
}

fn save_load_and_overwrite() {
    let install = install_with_two_saves();
    let session = install.start();
    assert_eq!(session.load(1), 10);
    assert_eq!(session.load(2), 20);

    // From the world of slot 2, over slot 1. The game writes a new file and removes the old.
    session.set_gold(30);
    session.save(1);
    assert_eq!(session.load(2), 20);
    assert_eq!(session.load(1), 30);

    let session = install.start();
    assert_eq!(session.load(1), 30);
    assert_eq!(session.load(2), 20);
    install.assert_only_game_files();
}

fn a_save_read_after_the_load_function_returned() {
    let install = install_with_two_saves();
    game().style = LoadStyle::Later;
    let session = install.start();
    assert_eq!(session.load(1), 10);
    // The data was there before mods heard that the world is ready.
    assert_eq!(session.lua("return READY_WITH"), 10);
    session.set_gold(11);
    session.save(1);
    assert_eq!(session.load(2), 20);
    assert_eq!(session.load(1), 11);
    install.assert_only_game_files();
}

fn two_saves_read_pause_the_writes(style: LoadStyle) {
    let install = install_with_two_saves();
    let cosaves = || fablex_sdk::CoSaveFolder::new(&install.mods()).cosaves();
    let before = cosaves();
    game().style = style;
    let session = install.start();
    session.load(1);
    install.assert_logged("read more than one save file");
    session.set_gold(99);
    session.save(1);
    assert_eq!(cosaves(), before);

    // A load that reads one save ends the pause.
    game().style = LoadStyle::Direct;
    assert_eq!(session.load(2), 20);
    session.set_gold(21);
    session.save(2);
    assert_eq!(session.load(2), 21);
    install.assert_only_game_files();
}

#[test]
fn saves_with_generated_names_keep_their_mod_data() {
    // The runtime needs more stack than a test thread has.
    let scenarios = std::thread::Builder::new().stack_size(8 * 1024 * 1024);
    let scenarios = scenarios.spawn(|| {
        save_load_and_overwrite();
        a_save_read_after_the_load_function_returned();
        two_saves_read_pause_the_writes(LoadStyle::ReadsTwo);
        two_saves_read_pause_the_writes(LoadStyle::ReadsAnotherLater);
        let _ = shutdown_runtime();
    });
    scenarios.unwrap().join().unwrap();
}
