//! `--mode start-up`: a game that is as unhelpful as a real one (`#395`).
//!
//! The other modes hand FableExt what it needs. This one does what a released game does. Each
//! [`Part`] is on unless `--without <part>` turns it off.
//!
//! The mode is made for three runs in one folder:
//!
//! 1. The first run writes the game's files, the ID table and the mods. With them in place, it
//!    starts FableExt while the code cannot be read ([`Part::LateCode`]).
//! 2. The second run is an ordinary start, with a new game.
//! 3. The third run is an ordinary start too, with the address cache and the saves of the
//!    second. The EXE must load at another address then. Windows gives a new copy of a file a
//!    new address, so CI copies the EXE again before each run. It repeats a run that ends with
//!    [`EXIT_SAME_ADDRESS`].

// The game itself runs only on Windows.
#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use fablex_bxml::{bxml_to_data_document, data_to_bxml_document};
use fablex_formats::BxmlDocument;
use fablex_scene::{DataDocument, DataNode, TypedValue};
use serde_json::{json, Value};

/// Exit code of a run at the same address as the one before.
pub const EXIT_SAME_ADDRESS: i32 = 3;

/// One way in which this game is like a released one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part {
    /// Tables that mods patch exist only in the game's own files: one is loose, one is in an
    /// archive. The game tries the loose file first and goes on only if it is "not found".
    Originals,
    /// The game calls its functions on a second thread too.
    SecondThread,
    /// The code cannot be read yet when FableExt first starts with mods.
    LateCode,
    /// The EXE loads at another address in each run.
    MovedAddress,
    /// Saves are in a managed folder: generated names, an index, and functions that get a slot.
    ManagedSaves,
    /// The game also writes to a file that a mod replaces, and opens a file with the same
    /// path in another folder.
    OtherOpens,
    /// The game also uses file functions that FableExt does not redirect. In recon mode they are
    /// in the report. Without it, they are not hooked.
    UnwatchedCalls,
}

impl Part {
    const ALL: [(&'static str, Self); 7] = [
        ("originals", Self::Originals),
        ("second-thread", Self::SecondThread),
        ("late-code", Self::LateCode),
        ("moved-address", Self::MovedAddress),
        ("managed-saves", Self::ManagedSaves),
        ("other-opens", Self::OtherOpens),
        ("unwatched-calls", Self::UnwatchedCalls),
    ];

    pub fn parse(name: &str) -> Result<Self, String> {
        Self::ALL
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, part)| *part)
            .ok_or_else(|| {
                let known: Vec<&str> = Self::ALL.iter().map(|(known, _)| *known).collect();
                format!("unknown part '{name}' (expected {})", known.join(", "))
            })
    }

    /// Every part except `without`.
    pub fn all_but(without: &[Self]) -> BTreeSet<Self> {
        let all = Self::ALL.iter().map(|(_, part)| *part);
        all.filter(|part| !without.contains(part)).collect()
    }
}

const LOOSE_TABLE: &str = "Media/Data/Prices.bxml";
const ARCHIVED_TABLE: &str = "Media/Data/Shops.bxml";
const ARCHIVE: &str = "Media/Packages/Data.zip";
const TITLE: &str = "Media/UI/Title.txt";
const NO_FILE: &str = "Media/UI/NoSuchFile.txt";
const GAME_TITLE: &str = "title of the game";
const MOD_TITLE: &str = "title of the mod";
const OTHER_TITLE: &str = "title of another program";

const SAVE_INDEX: &str = "containers.index";
/// Matches the generated save names, but not [`SAVE_INDEX`].
const SAVE_NAMES: &str = "????????????????????????????????";

/// Where the made-up game keeps its files.
#[derive(Debug, Clone)]
pub struct Folders {
    pub game: PathBuf,
    pub mods: PathBuf,
}

impl Folders {
    /// `mods` is the `FableExtMods` folder inside the game's folder.
    pub fn new(mods: &Path) -> Result<Self, String> {
        let game = mods.parent().ok_or("the mods folder has no parent")?;
        Ok(Self {
            game: game.to_owned(),
            mods: mods.to_owned(),
        })
    }

    /// The user's data, outside the game's folder.
    fn user(&self) -> PathBuf {
        self.game.with_extension("user")
    }

    fn save_root(&self) -> PathBuf {
        self.user().join("wgs")
    }

    fn saves(&self) -> PathBuf {
        self.save_root().join("000901F2_4C")
    }

    /// Holds the load address of the last run. A new folder has no such file.
    fn last_run(&self) -> PathBuf {
        self.user().join("last_run.txt")
    }
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) -> Result<(), String> {
    let folder = path.parent().ok_or("path without a folder")?;
    fs::create_dir_all(folder)
        .and_then(|()| fs::write(path, bytes))
        .map_err(|e| format!("write {}: {e}", path.display()))
}

fn table(cost: i32) -> Result<Vec<u8>, String> {
    let mut root = DataNode::new("Prices");
    root.attributes.insert("cost".into(), TypedValue::I32(cost));
    data_to_bxml_document(&DataDocument::new(root))
        .and_then(|table| table.to_bytes())
        .map_err(|e| e.to_string())
}

fn cost_in(table: &[u8]) -> Result<i32, String> {
    let table = BxmlDocument::from_bytes(table)
        .and_then(|table| bxml_to_data_document(&table))
        .map_err(|e| e.to_string())?;
    match table.root.attributes.get("cost") {
        Some(TypedValue::I32(cost)) => Ok(*cost),
        other => Err(format!("no cost in the table: {other:?}")),
    }
}

/// Writes the game's files, the ID table and one mod for each part that needs one.
pub fn install(folders: &Folders, parts: &BTreeSet<Part>) -> Result<(), String> {
    let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let member = table(10)?;
    archive
        .start_file(ARCHIVED_TABLE, zip::write::SimpleFileOptions::default())
        .map_err(|e| e.to_string())?;
    archive.write_all(&member).map_err(|e| e.to_string())?;
    let archive = archive.finish().map_err(|e| e.to_string())?.into_inner();

    write(&folders.game.join(LOOSE_TABLE), table(100)?)?;
    write(&folders.game.join(ARCHIVE), archive)?;
    write(&folders.game.join(TITLE), GAME_TITLE)?;
    write(&folders.user().join(TITLE), OTHER_TITLE)?;
    fs::create_dir_all(folders.saves()).map_err(|e| e.to_string())?;

    let text = serde_json::to_string_pretty(&id_table(folders)).map_err(|e| e.to_string())?;
    write(&folders.mods.join("_bin/fablex-ids.json"), text)?;

    let has = |part| parts.contains(&part);
    if has(Part::Originals) {
        let dir = add_mod(folders, "new_prices", json!({}))?;
        for (name, target, factor) in [
            ("loose", LOOSE_TABLE, 0.5),
            ("archived", ARCHIVED_TABLE, 2.0),
        ] {
            let patch = json!({
                "schema_version": 1,
                "target": target,
                "operations": [{
                    "op": "multiply", "path": "Prices/@cost", "value": factor, "value_type": "i32",
                }],
            });
            write(
                &dir.join(format!("patches/{name}.patch.json")),
                patch.to_string(),
            )?;
        }
    }
    if has(Part::OtherOpens) {
        let dir = add_mod(folders, "new_title", json!({ "tiers": { "assets": true } }))?;
        write(&dir.join("assets").join(TITLE), MOD_TITLE)?;
    }
    if has(Part::ManagedSaves) {
        let ids = ["real.gold_found", "real.show_gold"];
        add_script(folders, "purse", &ids, PURSE)?;
    }
    if has(Part::MovedAddress) {
        let ids = ["real.hero_vtable", "real.show_vtable"];
        add_script(folders, "vtable", &ids, VTABLE)?;
    }
    add_script(folders, "own_values", &[], OWN_VALUES)?;
    add_script(folders, "double_damage", &["real.damage"], DOUBLE_DAMAGE)
}

/// Counts gold and keeps the count with the save.
const PURSE: &str = r#"
GOLD = 0
function on_save() fablex.cosave.set("gold", GOLD) end
function on_load() GOLD = fablex.cosave.get("gold") or -1 end
function on_tick()
  local ok, found = fablex.addr.call("real.gold_found")
  if ok then GOLD = GOLD + found end
  fablex.addr.call("real.show_gold", GOLD)
end
"#;

const VTABLE: &str = r#"
function on_tick()
  local vtable = fablex.addr.resolve_id("real.hero_vtable")
  fablex.addr.call("real.show_vtable", vtable)
end
"#;

const DOUBLE_DAMAGE: &str = r#"
fablex.addr.hook("real.damage", function(args, original)
  return original(args[1] * 2)
end)
"#;

/// Changes values that the ID table's `pipelines` block feeds. It names no function.
const OWN_VALUES: &str = r#"
assert(fablex.has("pipeline.economy.price") and fablex.has("pipeline.combat.damage"))
fablex.pipeline("economy.price"):multiply(function(ev)
  if ev.item_id == "7" then return 0.5 end
end)
fablex.pipeline("combat.damage"):add(function(ev) return ev.base_damage * 2 end)
"#;

fn add_mod(folders: &Folders, id: &str, more: Value) -> Result<PathBuf, String> {
    let mut manifest = json!({
        "schema_version": 1, "mod_id": id, "name": id, "version": "1.0.0", "author": "CI",
    });
    if let (Some(manifest), Value::Object(more)) = (manifest.as_object_mut(), more) {
        manifest.extend(more);
    }
    let dir = folders.mods.join(id);
    write(&dir.join("manifest.json"), manifest.to_string())?;
    Ok(dir)
}

fn add_script(folders: &Folders, id: &str, ids: &[&str], script: &str) -> Result<(), String> {
    let more = json!({ "requires_ids": ids, "tiers": { "scripts": ["scripts/main.lua"] } });
    let dir = add_mod(folders, id, more)?;
    write(&dir.join("scripts/main.lua"), script)
}

/// Finds the functions of `play` by their markers.
fn id_table(folders: &Folders) -> Value {
    let function = |mark: u8, args: &[&str], result: &str| {
        json!({
            "kind": "function",
            "prototype": { "args": args, "return": result },
            "signatures": [{
                "kind": "pattern", "pattern": format!("0F 1F 80 58 4C 42 {mark:02X} E9"),
            }],
        })
    };
    json!({
        "format": 1,
        "game": "dummy-dx12-host",
        "table_version": 1,
        "ids": {
            "real.damage": function(0x20, &["f32"], "f32"),
            "real.gold_found": function(0x21, &[], "int"),
            "real.show_gold": function(0x22, &["int"], "void"),
            "real.show_vtable": function(0x23, &["ptr"], "void"),
            // The code that loads the vtable's address gives the vtable away.
            "real.hero_vtable": {
                "kind": "vtable",
                "signatures": [{
                    "kind": "pattern",
                    "pattern": "0F 1F 80 58 4C 42 24 48 8D 05",
                    "offset": 7,
                    "rip": { "disp_at": 3, "insn_len": 7 },
                }],
            },
            "game.save_game": function(0x25, &["int"], "int"),
            "game.load_game": function(0x26, &["int"], "int"),
            "game.world_loaded": function(0x27, &[], "void"),
            "real.price": function(0x28, &["ptr", "int"], "int"),
            "real.hurt": function(0x29, &["ptr", "f32"], "f32"),
        },
        "pipelines": {
            "economy.price": [{
                "function": "real.price", "value": "return",
                "context": { "item_id": { "arg": 1, "as": "item" } },
            }],
            "combat.damage": [{ "function": "real.hurt", "value": { "arg": 1 } }],
        },
        "save_folder": { "path": folders.save_root(), "files": SAVE_NAMES },
        "builds": {},
    })
}

/// The managed save folder. Every write gives a save a new name, and the index says which
/// name belongs to which slot.
#[derive(Debug)]
struct SaveFolder {
    folder: PathBuf,
    writes: u64,
    slots: BTreeMap<u64, String>,
}

impl SaveFolder {
    fn open(folder: PathBuf) -> std::io::Result<Self> {
        let index = match fs::read_to_string(folder.join(SAVE_INDEX)) {
            // A new game has no index yet.
            Err(_) if fs::read_dir(&folder)?.next().is_none() => String::new(),
            other => other?,
        };
        let mut numbered: BTreeMap<u64, String> = index
            .lines()
            .filter_map(|line| line.split_once('='))
            .filter_map(|(slot, name)| Some((slot.parse().ok()?, name.to_owned())))
            .collect();
        // Line 0 counts the writes.
        let writes = numbered.remove(&0).and_then(|n| n.parse().ok());
        Ok(Self {
            folder,
            writes: writes.unwrap_or(0),
            slots: numbered,
        })
    }

    fn save(&mut self, slot: u64) -> std::io::Result<()> {
        // Saves a few milliseconds apart can get the same file time.
        std::thread::sleep(std::time::Duration::from_millis(20));
        self.writes += 1;
        let name = format!("{:032X}", self.writes.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let world = format!("slot {slot}, write {}", self.writes);
        fs::write(self.folder.join(&name), world)?;
        if let Some(old) = self.slots.insert(slot, name) {
            fs::remove_file(self.folder.join(old))?;
        }
        let mut index = format!("0={}\n", self.writes);
        for (slot, name) in &self.slots {
            index.push_str(&format!("{slot}={name}\n"));
        }
        fs::write(self.folder.join(SAVE_INDEX), index)
    }

    fn load(&self, slot: u64) -> std::io::Result<String> {
        let name = self.slots.get(&slot).ok_or(std::io::ErrorKind::NotFound)?;
        fs::read_to_string(self.folder.join(name))
    }

    /// Files that the game did not write.
    fn strangers(&self) -> std::io::Result<Vec<String>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(&self.folder)? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            if name != SAVE_INDEX && !self.slots.values().any(|save| *save == name) {
                out.push(name);
            }
        }
        Ok(out)
    }
}

#[cfg(windows)]
pub mod play {
    //! Plays the game: calls its functions, opens its files and shows frames.
    #![allow(unsafe_code)]

    use std::io::ErrorKind;
    use std::sync::atomic::{AtomicI64, AtomicU64, Ordering::SeqCst};
    use std::sync::{Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use windows::core::{s, w, HRESULT, HSTRING, PCSTR, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, GENERIC_READ};
    use windows::Win32::Storage::FileSystem::{
        CreateFile2, GetFileAttributesExW, GetFileExInfoStandard, FILE_SHARE_READ, OPEN_EXISTING,
        WIN32_FILE_ATTRIBUTE_DATA,
    };
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::Win32::System::Memory::{
        VirtualProtect, PAGE_EXECUTE_READWRITE, PAGE_PROTECTION_FLAGS,
    };

    use super::*;
    use crate::win_host::{CoreApi, WarpDx12Harness};

    static SAVE_FOLDER: Mutex<PathBuf> = Mutex::new(PathBuf::new());
    static GOLD_FOUND: AtomicI64 = AtomicI64::new(0);
    /// What the mod `purse` last told the game to show.
    static GOLD_SHOWN: AtomicI64 = AtomicI64::new(0);
    static VTABLE_SHOWN: AtomicU64 = AtomicU64::new(0);

    fn save_folder() -> std::io::Result<SaveFolder> {
        let folder = SAVE_FOLDER.lock().unwrap_or_else(PoisonError::into_inner);
        SaveFolder::open(folder.clone())
    }

    marked!(damage, "0x20", (amount: f32) -> f32, { amount });
    marked!(gold_found, "0x21", () -> i64, { GOLD_FOUND.swap(0, SeqCst) });
    marked!(show_gold, "0x22", (gold: i64), { GOLD_SHOWN.store(gold, SeqCst); });
    marked!(show_vtable, "0x23", (vtable: u64), { VTABLE_SHOWN.store(vtable, SeqCst); });
    marked!(save_game, "0x25", (slot: u64) -> i64, {
        let saved = save_folder().and_then(|mut saves| saves.save(slot));
        i64::from(saved.is_ok())
    });
    marked!(load_game, "0x26", (slot: u64) -> i64, {
        let loaded = save_folder().and_then(|saves| saves.load(slot));
        i64::from(loaded.is_ok())
    });
    marked!(world_loaded, "0x27", (), {});
    marked!(price, "0x28", (_shop: u64, item: i32) -> i32, { item * 10 });
    marked!(hurt, "0x29", (_who: u64, amount: f32) -> f32, { amount });

    /// A table of code addresses, so its bytes depend on where the EXE is loaded.
    static HERO_VTABLE: [extern "C" fn(f32) -> f32; 2] = [damage, damage];

    #[unsafe(naked)]
    extern "C" fn hero_vtable() -> u64 {
        core::arch::naked_asm!(
            ".byte 0x0F, 0x1F, 0x80, 0x58, 0x4C, 0x42, 0x24",
            "lea rax, [rip + {table}]",
            "ret",
            table = sym HERO_VTABLE,
        )
    }

    /// Calls through a pointer, as the compiler could otherwise skip the hooked entry.
    fn hit(amount: f32) -> f32 {
        let damage: extern "C" fn(f32) -> f32 = std::hint::black_box(damage);
        damage(amount)
    }

    /// What two items cost and how much a blow of 10 hurts, called as in [`hit`].
    fn values() -> (i32, i32, f32) {
        let price: extern "C" fn(u64, i32) -> i32 = std::hint::black_box(price);
        let hurt: extern "C" fn(u64, f32) -> f32 = std::hint::black_box(hurt);
        (price(0, 7), price(0, 8), hurt(0, 10.0))
    }

    /// The game being played, and everything that went wrong so far.
    struct Play<'a> {
        folders: Folders,
        parts: BTreeSet<Part>,
        core: &'a CoreApi,
        dx12: &'a mut WarpDx12Harness,
        faults: Vec<String>,
    }

    /// Frames after which FableExt counts a start as good. Fewer look like a crash.
    const HEALTHY_FRAMES: usize = 12;

    /// Plays one run. The error lists every check that failed.
    pub fn run(
        folders: Folders,
        parts: BTreeSet<Part>,
        core: &CoreApi,
        dx12: &mut WarpDx12Harness,
    ) -> Result<(), String> {
        let keep = [show_gold as extern "C" fn(i64) as usize];
        std::hint::black_box((
            keep,
            gold_found as extern "C" fn() -> i64,
            show_vtable as extern "C" fn(u64),
        ));
        folders
            .saves()
            .clone_into(&mut SAVE_FOLDER.lock().unwrap_or_else(PoisonError::into_inner));

        let base = exe_base()?;
        let last_base = fs::read_to_string(folders.last_run()).ok();
        println!("dummy-dx12-host: start-up at {base:#X}, last run at {last_base:?}");
        if parts.contains(&Part::MovedAddress) && last_base == Some(format!("{base:#X}")) {
            std::process::exit(EXIT_SAME_ADDRESS);
        }

        let mut play = Play {
            folders,
            parts,
            core,
            dx12,
            faults: Vec::new(),
        };
        if last_base.is_none() {
            play.frames(HEALTHY_FRAMES)?;
            play.stop();
            install(&play.folders, &play.parts)?;
            if play.has(Part::LateCode) {
                play.start_with_late_code(base)?;
            }
        } else {
            play.ordinary_run()?;
        }
        if play.faults.is_empty() {
            return write(&play.folders.last_run(), format!("{base:#X}"));
        }
        Err(format!(
            "start-up checks failed:\n{}",
            play.faults.join("\n")
        ))
    }

    impl Play<'_> {
        /// FableExt came up with the game, and everything is in place.
        fn ordinary_run(&mut self) -> Result<(), String> {
            self.frames(HEALTHY_FRAMES)?;
            self.fight()?;
            if self.has(Part::Originals) {
                self.read_tables();
            }
            if self.has(Part::OtherOpens) {
                self.open_other_files();
            }
            if self.has(Part::UnwatchedCalls) {
                self.use_unwatched_functions()?;
            }
            if self.has(Part::MovedAddress) {
                let (shown, real) = (VTABLE_SHOWN.load(SeqCst), hero_vtable());
                self.expect(shown == real, || {
                    format!("moved-address: the vtable is at {real:#X}, but the mod got {shown:#X}")
                });
            }
            if self.has(Part::ManagedSaves) {
                self.save_and_load()?;
            }
            self.stop();
            if self.has(Part::UnwatchedCalls) && self.recon()? {
                self.check_recon_report()?;
            }
            self.check_game_files()
        }

        /// Whether the config file turns recon mode on.
        fn recon(&self) -> Result<bool, String> {
            let config = fs::read_to_string(self.folders.mods.join("_config/fablex.toml"));
            Ok(config.map_err(|e| e.to_string())?.contains("recon = true"))
        }

        fn has(&self, part: Part) -> bool {
            self.parts.contains(&part)
        }

        fn expect(&mut self, ok: bool, fault: impl FnOnce() -> String) {
            if !ok {
                self.faults.push(fault());
            }
        }

        fn frames(&mut self, count: usize) -> Result<(), String> {
            self.dx12.submit_both_queues_and_present(count)
        }

        fn stop(&self) {
            // SAFETY: an export of the loaded core without arguments, called between frames.
            let _ = unsafe { (self.core.shutdown)() };
        }

        /// Calls a function of the game on the thread this game uses for it.
        fn game_call<T: Send + 'static>(
            &self,
            call: impl FnOnce() -> T + Send + 'static,
        ) -> Result<T, String> {
            if !self.has(Part::SecondThread) {
                return Ok(call());
            }
            let thread = std::thread::spawn(call);
            thread.join().map_err(|_| "a game thread panicked".into())
        }

        /// FableExt must see that it cannot read the code, and leave it alone.
        fn start_with_late_code(&mut self, base: usize) -> Result<(), String> {
            let starts = FunctionStarts::of_exe(base)?;
            let status = starts.scramble_during(self.core.bootstrap)?;
            if status != 0 {
                return Err(format!(
                    "late-code: FableExt did not start: status {status}"
                ));
            }
            self.frames(HEALTHY_FRAMES)?;
            let dealt = hit(10.0);
            self.expect(dealt == 10.0, || {
                format!("late-code: 10 damage became {dealt}, so unreadable code was hooked")
            });
            self.stop();
            let path = self.folders.mods.join("_runtime/logs/fablex.jsonl");
            let log = fs::read_to_string(path).unwrap_or_default();
            self.expect(log.contains("still encrypted or not loaded"), || {
                "late-code: FableExt's log does not say that the code cannot be read".into()
            });
            Ok(())
        }

        /// Hits on the frame thread, and on a second thread while frames go on.
        fn fight(&mut self) -> Result<(), String> {
            let dealt = hit(10.0);
            self.expect(dealt == 20.0, || {
                format!("the mod doubles damage, but 10 became {dealt} on the frame thread")
            });
            let changed = (35, 80, 30.0);
            let found = values();
            self.expect(found == changed, || {
                format!("a mod changes values to {changed:?}, but they are {found:?}")
            });
            if !self.has(Part::SecondThread) {
                return Ok(());
            }
            // No frame runs meanwhile, so Lua is never busy.
            let found = self.game_call(values)?;
            self.expect(found == changed, || {
                format!(
                    "second-thread: a mod changes values to {changed:?}, but they are {found:?}"
                )
            });
            const HITS: usize = 60;
            let fight = std::thread::spawn(|| {
                let one = |_| {
                    std::thread::sleep(Duration::from_millis(1));
                    hit(10.0)
                };
                (0..HITS).map(one).collect::<Vec<f32>>()
            });
            while !fight.is_finished() {
                self.frames(1)?;
            }
            let dealt = fight.join().map_err(|_| "the fight thread panicked")?;
            // A hook gives up when Lua is busy for too long, so a slow PC may skip some.
            let doubled = dealt.iter().filter(|dealt| **dealt == 20.0).count();
            let plain = dealt.iter().filter(|dealt| **dealt == 10.0).count();
            self.expect(doubled + plain == HITS && doubled > HITS / 2, || {
                format!(
                    "second-thread: of {HITS} hits, {doubled} were doubled and {plain} were not"
                )
            });
            Ok(())
        }

        fn read_tables(&mut self) {
            for (file, cost) in [(LOOSE_TABLE, 50), (ARCHIVED_TABLE, 20)] {
                let found = self.read_table(file);
                self.expect(found == Ok(cost), || {
                    format!("originals: the cost in {file} must be {cost}, got {found:?}")
                });
            }
        }

        /// Reads a table as a game does: the loose file, or else the one in the archive.
        fn read_table(&self, file: &str) -> Result<i32, String> {
            match fs::read(self.folders.game.join(file)) {
                Ok(bytes) => cost_in(&bytes),
                Err(e) if e.kind() == ErrorKind::NotFound => self.read_archived_table(file),
                Err(e) => Err(format!("damaged installation: {e}")),
            }
        }

        fn read_archived_table(&self, file: &str) -> Result<i32, String> {
            let archive = fs::File::open(self.folders.game.join(ARCHIVE));
            let archive = archive.map_err(|e| e.to_string())?;
            let mut archive = zip::ZipArchive::new(archive).map_err(|e| e.to_string())?;
            let mut member = archive.by_name(file).map_err(|e| e.to_string())?;
            let mut bytes = Vec::new();
            std::io::copy(&mut member, &mut bytes).map_err(|e| e.to_string())?;
            cost_in(&bytes)
        }

        /// What this run writes over the game's title.
        fn new_title() -> String {
            format!("title written by run {}", std::process::id())
        }

        fn open_other_files(&mut self) {
            let title = self.folders.game.join(TITLE);
            let read = fs::read_to_string(&title).map_err(|e| e.to_string());
            self.expect(read.as_deref() == Ok(MOD_TITLE), || {
                format!("other-opens: the game must read the mod's title, got {read:?}")
            });
            let written = fs::write(&title, Self::new_title());
            self.expect(written.is_ok(), || {
                format!("other-opens: the game cannot write to its file: {written:?}")
            });
            let other = fs::read_to_string(self.folders.user().join(TITLE));
            let other = other.map_err(|e| e.to_string());
            self.expect(other.as_deref() == Ok(OTHER_TITLE), || {
                format!("other-opens: a file outside the game's folder must stay, got {other:?}")
            });
        }

        /// Opens a file with `CreateFile2` and measures others with `GetFileAttributesExW`.
        fn use_unwatched_functions(&mut self) -> Result<(), String> {
            let recon = self.recon()?;
            for name in [s!("CreateFile2"), s!("GetFileAttributesExW")] {
                let hooked = is_hooked(name)?;
                self.expect(hooked == recon, || {
                    format!(
                        "unwatched-calls: with recon = {recon}, a function has hooked = {hooked}"
                    )
                });
            }

            let title = self.folders.game.join(TITLE);
            let opened = open_with_create_file2(&title);
            self.expect(opened.is_ok(), || {
                format!("unwatched-calls: CreateFile2 cannot open the title: {opened:?}")
            });
            let size = size_with_attributes(&title);
            self.expect(size.is_ok_and(|size| size > 0), || {
                format!("unwatched-calls: the title must have a size, got {size:?}")
            });
            let missing = size_with_attributes(&self.folders.game.join(NO_FILE));
            self.expect(missing == Err(ERROR_FILE_NOT_FOUND.to_hresult()), || {
                format!("unwatched-calls: a file that is not there must be \"not found\", got {missing:?}")
            });
            Ok(())
        }

        /// The report must have the calls of [`Self::use_unwatched_functions`].
        fn check_recon_report(&mut self) -> Result<(), String> {
            let path = self.folders.mods.join("_runtime/logs/recon_report.json");
            let report = fs::read_to_string(&path).map_err(|e| format!("no recon report: {e}"))?;
            let report: Value = serde_json::from_str(&report).map_err(|e| e.to_string())?;
            let calls = &report["unwatched_file_calls"];
            let functions = calls.as_array().map_or(0, Vec::len);
            self.expect(functions == 4, || {
                format!("unwatched-calls: the report must have 4 functions: {calls:#}")
            });
            // The game opens one file with CreateFile2, and searches no folder. FableExt searches
            // the game's folder, and Windows must not use CreateFile2 inside CreateFileW.
            for (function, count) in [("CreateFile2", 1), ("FindFirstFileExW", 0)] {
                let mut entries = calls.as_array().into_iter().flatten();
                let entry = entries.find(|entry| entry["function"] == function);
                self.expect(entry.is_some_and(|e| e["in_game_folder"] == count), || {
                    format!("unwatched-calls: the game called {function} {count} times: {calls:#}")
                });
            }
            let replaced = self.has(Part::OtherOpens);
            for (function, file, replaced) in [
                ("CreateFile2", TITLE, replaced),
                ("GetFileAttributesExW", TITLE, replaced),
                ("GetFileAttributesExW", NO_FILE, false),
            ] {
                let path = self.folders.game.join(file);
                let expected = json!({ "path": path, "replaced_by_mod": replaced });
                let entry = calls.as_array().into_iter().flatten();
                let paths = entry
                    .filter(|entry| entry["function"] == function)
                    .filter_map(|entry| entry["first_paths"].as_array());
                let found = paths.flatten().any(|path| *path == expected);
                self.expect(found, || {
                    format!(
                        "unwatched-calls: {function} {expected} is not in the report: {calls:#}"
                    )
                });
            }
            Ok(())
        }

        /// Without FableExt, every file on the disk is the one the game left there.
        fn check_game_files(&mut self) -> Result<(), String> {
            if self.has(Part::Originals) {
                let tables = (
                    self.read_table(LOOSE_TABLE),
                    self.read_table(ARCHIVED_TABLE),
                );
                self.expect(tables == (Ok(100), Ok(10)), || {
                    format!("originals: the game's own tables changed: {tables:?}")
                });
            }
            if self.has(Part::OtherOpens) {
                let read = |path: PathBuf| fs::read_to_string(path).map_err(|e| e.to_string());
                let game = read(self.folders.game.join(TITLE))?;
                let of_mod = read(self.folders.mods.join("new_title/assets").join(TITLE))?;
                self.expect(game == Self::new_title(), || {
                    format!("other-opens: the game's write went elsewhere, its file holds {game:?}")
                });
                self.expect(of_mod == MOD_TITLE, || {
                    format!("other-opens: the game wrote into the mod's file: {of_mod:?}")
                });
            }
            Ok(())
        }

        /// The gold a mod counts must follow the saves, also from one run to the next.
        fn save_and_load(&mut self) -> Result<(), String> {
            let new_game = save_folder().is_ok_and(|saves| saves.slots.is_empty());
            if new_game {
                self.enter_world()?;
                self.find_gold(10, 10)?;
                self.save(1)?;
                self.find_gold(5, 15)?;
                self.save(2)?;
                self.load(1, 10)?;
                self.find_gold(1, 11)?;
                self.save(1)?;
                self.load(2, 15)?;
            }
            self.load(1, 11)?;
            self.load(2, 15)?;

            let strangers = save_folder().and_then(|saves| saves.strangers());
            let strangers = strangers.map_err(|e| e.to_string())?;
            self.expect(strangers.is_empty(), || {
                format!("managed-saves: files in the save folder that are not the game's: {strangers:?}")
            });
            Ok(())
        }

        fn enter_world(&mut self) -> Result<(), String> {
            let world_loaded: extern "C" fn() = std::hint::black_box(world_loaded);
            self.game_call(move || {
                world_loaded();
            })?;
            self.frames(2)
        }

        fn find_gold(&mut self, found: i64, total: i64) -> Result<(), String> {
            GOLD_FOUND.store(found, SeqCst);
            self.expect_gold(total, "after finding gold")
        }

        fn save(&mut self, slot: u64) -> Result<(), String> {
            let save_game: extern "C" fn(u64) -> i64 = std::hint::black_box(save_game);
            let saved = self.game_call(move || save_game(slot))?;
            self.expect(saved == 1, || {
                format!("the game could not save slot {slot}")
            });
            self.frames(2)
        }

        fn load(&mut self, slot: u64, gold: i64) -> Result<(), String> {
            let load_game: extern "C" fn(u64) -> i64 = std::hint::black_box(load_game);
            let loaded = self.game_call(move || load_game(slot))?;
            self.expect(loaded == 1, || {
                format!("the game could not load slot {slot}")
            });
            self.frames(1)?;
            self.enter_world()?;
            self.expect_gold(gold, &format!("after loading slot {slot}"))
        }

        /// Shows frames until the mod shows this amount, and then a few more.
        fn expect_gold(&mut self, gold: i64, when: &str) -> Result<(), String> {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                self.frames(1)?;
                if GOLD_SHOWN.load(SeqCst) == gold || Instant::now() > deadline {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            self.frames(3)?;
            let shown = GOLD_SHOWN.load(SeqCst);
            self.expect(shown == gold, || {
                format!("managed-saves: {gold} gold expected {when}, but the mod has {shown}")
            });
            Ok(())
        }
    }

    /// Whether a Windows file function starts with the jump that a hook puts there.
    fn is_hooked(name: PCSTR) -> Result<bool, String> {
        // SAFETY: kernelbase.dll is always loaded, and `name` ends with NUL.
        let function = unsafe {
            let dll = GetModuleHandleW(w!("kernelbase.dll")).map_err(|e| e.to_string())?;
            GetProcAddress(dll, name).ok_or("kernelbase.dll does not have the function")?
        };
        // SAFETY: code of a loaded DLL is readable.
        let first = unsafe { (function as *const u8).read() };
        Ok(matches!(first, 0xE9 | 0xEB))
    }

    fn open_with_create_file2(path: &Path) -> windows::core::Result<()> {
        let path = HSTRING::from(path);
        // SAFETY: `path` ends with NUL, and the handle is closed once.
        unsafe {
            let file = CreateFile2(&path, GENERIC_READ.0, FILE_SHARE_READ, OPEN_EXISTING, None)?;
            CloseHandle(file)
        }
    }

    fn size_with_attributes(path: &Path) -> Result<u32, HRESULT> {
        let path = HSTRING::from(path);
        let mut data = WIN32_FILE_ATTRIBUTE_DATA::default();
        // SAFETY: `path` ends with NUL, and `data` is what this level fills in.
        unsafe { GetFileAttributesExW(&path, GetFileExInfoStandard, (&raw mut data).cast()) }
            .map_err(|e| e.code())?;
        Ok(data.nFileSizeLow)
    }

    fn exe_base() -> Result<usize, String> {
        // SAFETY: NULL asks for this EXE, which stays loaded.
        let module = unsafe { GetModuleHandleW(PCWSTR::null()) };
        module.map(|m| m.0 as usize).map_err(|e| e.to_string())
    }

    /// The function list (`.pdata`) of this EXE. Each entry is three `u32`, the first of which
    /// is where the function starts.
    struct FunctionStarts {
        base: usize,
        first_entry: usize,
        end: usize,
        /// Functions of this EXE that Windows calls when a thread starts, as a list that ends
        /// with 0.
        thread_callbacks: Option<usize>,
    }

    impl FunctionStarts {
        fn of_exe(base: usize) -> Result<Self, String> {
            // SAFETY: the headers of a loaded EXE are mapped and readable.
            let read = |at: usize| unsafe { ((base + at) as *const u32).read_unaligned() } as usize;
            let optional_header = read(0x3C) + 24;
            let directory = |number: usize| {
                let at = optional_header + 112 + number * 8;
                (read(at), read(at + 4))
            };
            let (start, size) = directory(3);
            let (tls, _) = directory(9);
            // SAFETY: the TLS directory holds the address of the list in its fourth `u64`.
            let thread_callbacks =
                (tls != 0).then(|| unsafe { ((base + tls + 24) as *const usize).read() });
            if start == 0 || size < 12 {
                return Err("the EXE lists no functions".into());
            }
            Ok(Self {
                base,
                first_entry: base + start,
                end: base + start + size / 12 * 12,
                thread_callbacks: thread_callbacks.filter(|list| *list != 0),
            })
        }

        /// Runs `call` while the first byte of every function of this EXE is wrong, as if the
        /// code was still encrypted.
        fn scramble_during(&self, call: unsafe extern "C" fn() -> i32) -> Result<i32, String> {
            // SAFETY: `end` is the end of the mapped function list.
            let starts = (self.first_entry..self.end)
                .step_by(12)
                .map(|entry| unsafe { (entry as *const u32).read() } as usize);
            let (first, last) = starts.fold((usize::MAX, 0), |(first, last), start| {
                (first.min(start), last.max(start))
            });
            let code = Writable::new(self.base + first, last + 1 - first)?;
            // FableExt starts threads, and those must not run the scrambled callbacks.
            let callbacks = match self.thread_callbacks {
                Some(list) => {
                    let entry = Writable::new(list, 8)?;
                    // SAFETY: `list` has at least the 0 at its end.
                    Some((entry, unsafe { (list as *mut usize).replace(0) }))
                }
                None => None,
            };

            let status: i32;
            // SAFETY: nothing between the two loops runs code of this EXE: `call` is in the core
            // DLL, and the game has no other thread now. The second loop undoes the first. The
            // registers that must survive `call` are ones a called function has to keep.
            unsafe {
                core::arch::asm!(
                    "mov rcx, r12",
                    "2: mov eax, dword ptr [rcx]",
                    "xor byte ptr [r14 + rax], 0xFF",
                    "add rcx, 12",
                    "cmp rcx, r13",
                    "jb 2b",
                    "sub rsp, 32",
                    "call r15",
                    "add rsp, 32",
                    "mov rcx, r12",
                    "3: mov edx, dword ptr [rcx]",
                    "xor byte ptr [r14 + rdx], 0xFF",
                    "add rcx, 12",
                    "cmp rcx, r13",
                    "jb 3b",
                    in("r12") self.first_entry,
                    in("r13") self.end,
                    in("r14") self.base,
                    in("r15") call,
                    out("eax") status,
                    clobber_abi("C"),
                );
            }
            if let Some((entry, callback)) = callbacks {
                // SAFETY: `entry` is still writable.
                unsafe { (entry.start as *mut usize).write(callback) };
            }
            drop(code);
            Ok(status)
        }
    }

    /// A range of this EXE that can be written to until this is dropped.
    struct Writable {
        start: usize,
        size: usize,
        old: PAGE_PROTECTION_FLAGS,
    }

    impl Writable {
        fn new(start: usize, size: usize) -> Result<Self, String> {
            let mut old = PAGE_PROTECTION_FLAGS::default();
            // SAFETY: the range is in this EXE. It can still be read and run.
            unsafe { VirtualProtect(start as *const _, size, PAGE_EXECUTE_READWRITE, &mut old) }
                .map_err(|e| format!("cannot write to {start:#X}: {e}"))?;
            Ok(Self { start, size, old })
        }
    }

    impl Drop for Writable {
        fn drop(&mut self) {
            let mut now = PAGE_PROTECTION_FLAGS::default();
            // SAFETY: gives the range back the protection it had.
            let _ =
                unsafe { VirtualProtect(self.start as *const _, self.size, self.old, &mut now) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_have_names_and_can_be_left_out() {
        for (name, part) in Part::ALL {
            assert_eq!(Part::parse(name), Ok(part));
            assert!(!Part::all_but(&[part]).contains(&part));
        }
        assert_eq!(Part::all_but(&[]).len(), Part::ALL.len());
        assert!(Part::parse("kind").unwrap_err().contains("other-opens"));
    }

    #[test]
    fn installs_one_mod_per_part() {
        let tmp = tempfile::tempdir().unwrap();
        let folders = Folders::new(&tmp.path().join("Game/FableExtMods")).unwrap();
        let without = [Part::Originals, Part::ManagedSaves];
        install(&folders, &Part::all_but(&without)).unwrap();
        for (id, there) in [
            ("double_damage", true),
            ("new_title", true),
            ("vtable", true),
            ("purse", false),
            ("new_prices", false),
        ] {
            assert_eq!(folders.mods.join(id).is_dir(), there, "{id}");
        }
        let loose = fs::read(folders.game.join(LOOSE_TABLE)).unwrap();
        assert_eq!(cost_in(&loose), Ok(100));
        assert!(!folders.game.join(ARCHIVED_TABLE).exists());
    }

    #[test]
    fn every_save_gets_a_new_name_and_the_index_keeps_track() {
        let tmp = tempfile::tempdir().unwrap();
        let open = || SaveFolder::open(tmp.path().to_owned()).unwrap();
        for slot in [1, 2, 1] {
            open().save(slot).unwrap();
        }
        let saves = open();
        assert_eq!(saves.load(1).unwrap(), "slot 1, write 3");
        assert_eq!(saves.load(2).unwrap(), "slot 2, write 2");
        assert!(saves.load(3).is_err());
        assert!(saves
            .slots
            .values()
            .all(|name| name.len() == SAVE_NAMES.len()));
        assert!(saves.strangers().unwrap().is_empty());
        fs::write(tmp.path().join("extra"), "").unwrap();
        assert_eq!(saves.strangers().unwrap(), ["extra"]);
    }
}
