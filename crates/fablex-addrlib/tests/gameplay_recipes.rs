//! Gameplay recipes (the ID table's `gameplay` block): the bridge they make must behave
//! like the in-memory reference, wrong recipes must be refused, and one bad recipe must
//! never take another one with it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use fablex_addrlib::mockworld::{MockWorld, PLAYER_ADDRESS};
use fablex_addrlib::{
    check_call_args, write_field, Addressing, FieldRef, FunctionPrototype, HookArgValue, HookError,
    IdTable, MockAddressing, ScriptHookInstall, ScriptedHookFn, TableGameplay, GAMEPLAY_CALLER,
};
use fablex_bridge_api::{
    BridgeError, BridgeResult, FieldValue, GameplayBridge, GameplayIdEntry, GameplayOp,
    InMemoryGameplayBridge, MemoryAccess,
};
use serde_json::{json, Value};

const POTION: u32 = 41;
const SWORD: u32 = 42;
const STRENGTH: u32 = 7;

/// The mock world's fields plus a few game functions, enough to back every recipe kind.
struct FakeGame {
    mock: MockAddressing,
    table: IdTable,
    state: Mutex<GameState>,
}

#[derive(Default)]
struct GameState {
    items: BTreeMap<i64, i64>,
    stats: BTreeMap<i64, f32>,
    god_mode: bool,
    damage: f64,
    calls: Vec<String>,
    /// IDs that did not resolve on this build.
    missing: Vec<&'static str>,
}

fn function(args: &[&str], ret: &str) -> Value {
    json!({
        "kind": "function",
        "prototype": { "args": args, "return": ret },
        "signatures": [{ "kind": "string_ref", "string": "unused", "offset": 0 }]
    })
}

/// The mock table with game functions and `gameplay` in place of its own block.
fn table_json(gameplay: Value) -> Value {
    let mut table: Value = serde_json::from_str(&MockWorld::table().to_json().unwrap()).unwrap();
    for (id, entry) in [
        ("game.get_player", function(&[], "ptr")),
        (
            "game.add_item",
            function(&["ptr", "int", "int", "bool"], "void"),
        ),
        ("game.remove_item", function(&["ptr", "int", "int"], "bool")),
        ("game.count_item", function(&["ptr", "int"], "int")),
        ("game.get_stat", function(&["int"], "f32")),
        ("game.set_stat", function(&["int", "f32"], "void")),
        ("game.set_god", function(&["ptr", "bool"], "void")),
        ("game.is_god", function(&["ptr"], "bool")),
        ("game.set_damage", function(&["f64"], "void")),
        ("game.get_damage", function(&[], "f64")),
    ] {
        table["ids"][id] = entry;
    }
    for id in ["game.hour", "game.minute"] {
        table["ids"][id] = table["ids"][PLAYER].clone();
    }
    table["gameplay"] = gameplay;
    table
}

const PLAYER: &str = "world.player_singleton";

fn field(id: &str) -> Value {
    json!({ "kind": "field", "object": [PLAYER], "field": id })
}

fn call(function: &str, args: Value) -> Value {
    json!({ "kind": "call", "function": function, "args": args })
}

fn full_gameplay() -> Value {
    let me = json!({ "object": ["game.get_player"] });
    json!({
        "functions": {
            "player.get_health": field("character.health"),
            "player.set_health": field("character.health"),
            "player.get_max_health": field("character.max_health"),
            "player.set_max_health": field("character.max_health"),
            "player.get_god_mode": call("game.is_god", json!([me])),
            "player.set_god_mode": call("game.set_god", json!([me, "value"])),
            "player.get_damage_multiplier": call("game.get_damage", json!([])),
            "player.set_damage_multiplier": call("game.set_damage", json!(["value"])),
            "inventory.get_count": call("game.count_item", json!([me, "item"])),
            "inventory.add_item": call("game.add_item", json!([me, "item", "count", { "bool": true }])),
            "inventory.remove_item": call("game.remove_item", json!([me, "item", "count"])),
            "stats.get": call("game.get_stat", json!(["stat"])),
            "stats.set": call("game.set_stat", json!(["stat", "value"]))
        },
        "items": {
            "fable:health_potion": { "kind": "id", "raw": POTION },
            "fable:iron_sword": { "kind": "id", "raw": SWORD },
            "fable:gold": field("player.gold")
        },
        "stats": { "fable:strength": { "kind": "id", "raw": STRENGTH } }
    })
}

impl FakeGame {
    fn new(gameplay: Value) -> Arc<Self> {
        Self::with_world(gameplay, MockWorld::new(0, 0))
    }

    fn with_world(gameplay: Value, world: MockWorld) -> Arc<Self> {
        let table = IdTable::from_json(&table_json(gameplay).to_string()).unwrap();
        Arc::new(Self {
            mock: MockAddressing::new(Arc::new(world)),
            table,
            state: Mutex::new(GameState {
                damage: 1.0,
                ..GameState::default()
            }),
        })
    }

    fn gameplay(self: &Arc<Self>) -> (Option<TableGameplay>, BTreeMap<String, String>) {
        let addressing: Arc<dyn Addressing> = Arc::clone(self) as _;
        TableGameplay::new(&addressing, self.table.gameplay.clone())
    }

    fn set_singleton(&self, value: u64) {
        let at = self.resolve_id(PLAYER).unwrap();
        self.memory()
            .unwrap()
            .write(at, &value.to_le_bytes())
            .unwrap();
    }

    fn set(&self, id: &str, value: FieldValue) {
        write_field(self, PLAYER_ADDRESS, id, value).unwrap();
    }
}

impl Addressing for FakeGame {
    fn resolve_id(&self, id: &str) -> Result<u64, String> {
        if self.state.lock().unwrap().missing.contains(&id) {
            return Err("no signature matched".to_owned());
        }
        // An hour and the minute behind it, in place of a pointer.
        if let Some(at) = ["game.hour", "game.minute"].iter().position(|i| *i == id) {
            return Ok(self.mock.resolve_id(PLAYER)? + 4 * at as u64);
        }
        if id.starts_with("game.") {
            return Ok(0x1_4000_1000);
        }
        self.mock.resolve_id(id)
    }

    fn build_info(&self) -> Value {
        json!({})
    }

    fn prototype(&self, id: &str) -> Option<FunctionPrototype> {
        self.table.ids.get(id).and_then(|e| e.prototype.clone())
    }

    fn call_function(
        &self,
        caller: &str,
        id: &str,
        args: &[HookArgValue],
    ) -> Result<HookArgValue, String> {
        use HookArgValue::{Bool, Int, Ptr, Void, F32, F64};
        assert_eq!(caller, GAMEPLAY_CALLER);
        check_call_args(id, &self.prototype(id).unwrap(), args)?;
        let mut s = self.state.lock().unwrap();
        s.calls.push(id.to_owned());
        if let Some(Ptr(p)) = args.first() {
            assert_eq!(*p, PLAYER_ADDRESS, "{id} got a wrong object");
        }
        Ok(match (id, args) {
            ("game.get_player", []) => Ptr(PLAYER_ADDRESS),
            ("game.add_item", [_, Int(item), Int(count), Bool(true)]) => {
                *s.items.entry(*item).or_default() += count;
                Void
            }
            ("game.remove_item", [_, Int(item), Int(count)]) => {
                *s.items.entry(*item).or_default() -= count;
                Bool(true)
            }
            ("game.count_item", [_, Int(item)]) => {
                Int(s.items.get(item).copied().unwrap_or_default())
            }
            ("game.get_stat", [Int(stat)]) => F32(s.stats.get(stat).copied().unwrap_or_default()),
            ("game.set_stat", [Int(stat), F32(v)]) => {
                s.stats.insert(*stat, *v);
                Void
            }
            ("game.set_god", [_, Bool(on)]) => {
                s.god_mode = *on;
                Void
            }
            ("game.is_god", [_]) => Bool(s.god_mode),
            ("game.set_damage", [F64(v)]) => {
                s.damage = *v;
                Void
            }
            ("game.get_damage", []) => F64(s.damage),
            _ => panic!("unexpected call {id} {args:?}"),
        })
    }

    fn field(&self, id: &str) -> Result<FieldRef, String> {
        if self.state.lock().unwrap().missing.contains(&id) {
            return Err("no signature matched".to_owned());
        }
        self.mock.field(id)
    }

    fn memory(&self) -> Option<Arc<dyn MemoryAccess>> {
        self.mock.memory()
    }

    fn hook_native(&self, _: &str, _: u64, _: usize) -> Result<(u64, usize), HookError> {
        unreachable!()
    }
    fn hook_scripted(
        &self,
        _: &str,
        _: u64,
        _: usize,
        _: FunctionPrototype,
        _: ScriptedHookFn,
    ) -> Result<ScriptHookInstall, HookError> {
        unreachable!()
    }
    fn unhook(&self, _: &str, h: u64) -> Result<(), HookError> {
        Err(HookError::UnknownHandle(h))
    }
    fn unhook_all(&self, _: &str, _side: fablex_bridge_api::ModSide) {}
}

/// Small deterministic generator (xorshift64*), so a failure names a seed to replay.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) % n
    }
}

fn reference() -> InMemoryGameplayBridge {
    let row = |id, raw| GameplayIdEntry { id, raw };
    InMemoryGameplayBridge::with_id_tables(
        &[
            row("fable:health_potion", POTION),
            row("fable:iron_sword", SWORD),
            row("fable:gold", 1),
        ],
        &[row("fable:strength", STRENGTH)],
    )
}

/// Runs one random step on `g`; the text is the step and everything a mod can see of it.
fn step(rng: &mut Rng, g: &dyn GameplayBridge) -> String {
    const ITEMS: [&str; 5] = [
        "fable:health_potion",
        "fable:iron_sword",
        "fable:gold",
        "fable:unknown",
        "Not An ID",
    ];
    // Quarters are exact as f32, so storing one never changes it.
    const NUMBERS: [f64; 8] = [0.0, 0.25, 1.0, 42.5, 100.0, 5000.0, -1.0, f64::NAN];
    const COUNTS: [u32; 6] = [0, 1, 3, 250, 9_999, 10_000];
    let number = NUMBERS[rng.below(8) as usize];
    let item = ITEMS[rng.below(5) as usize];
    let count = COUNTS[rng.below(6) as usize];
    let stat = ["fable:strength", "fable:nope"][rng.below(2) as usize];
    fn show<T: std::fmt::Debug>(r: BridgeResult<T>) -> String {
        format!("{r:?}")
    }
    match rng.below(12) {
        0 => format!("health {}", show(g.player_health())),
        1 => format!("set_health {number} {}", show(g.set_player_health(number))),
        2 => format!("max {}", show(g.player_max_health())),
        3 => format!("set_max {number} {}", show(g.set_player_max_health(number))),
        4 => format!("damage {}", show(g.damage_multiplier())),
        5 => format!(
            "set_damage {number} {}",
            show(g.set_damage_multiplier(number))
        ),
        6 => {
            let on = number > 1.0;
            format!(
                "set_god {on} {} {}",
                show(g.set_god_mode(on)),
                show(g.god_mode())
            )
        }
        7 | 8 => format!("add {item} {count} {}", show(g.add_item(item, count))),
        9 => format!("remove {item} {count} {}", show(g.remove_item(item, count))),
        10 => format!("count {item} {}", show(g.item_count(item))),
        _ => format!(
            "stat {stat} {number} {} {}",
            show(g.set_stat(stat, number)),
            show(g.stat(stat))
        ),
    }
}

/// Runs the same random steps on both; `Err` is the first difference.
fn compare(gameplay: Value, seed: u64) -> Result<(), String> {
    let game = FakeGame::new(gameplay);
    game.set("player.gold", FieldValue::Int(0));
    let table = game.gameplay().0.expect("gameplay is on");
    let reference = reference();
    let (mut a, mut b) = (Rng(seed), Rng(seed));
    for i in 0..400 {
        let (want, got) = (step(&mut a, &reference), step(&mut b, &table));
        if want != got {
            return Err(format!(
                "seed {seed}, step {i}:\n  want {want}\n  got  {got}"
            ));
        }
    }
    Ok(())
}

#[test]
fn recipes_behave_like_the_reference_on_random_calls() {
    for seed in 1..=200 {
        if let Err(why) = compare(full_gameplay(), seed) {
            panic!("{why}");
        }
    }
}

/// The comparison above is only worth something if it notices a wrong recipe. Each of
/// these passes validation, because the types fit, and does the wrong thing.
#[test]
fn the_comparison_notices_wrong_recipes() {
    type Break = fn(&mut Value);
    let faults: [(&str, Break); 5] = [
        ("item and count swapped", |g| {
            g["functions"]["inventory.add_item"]["args"][1] = json!("count");
            g["functions"]["inventory.add_item"]["args"][2] = json!("item");
        }),
        ("health written to the maximum", |g| {
            g["functions"]["player.set_health"]["field"] = json!("character.max_health");
        }),
        ("wrong unit", |g| {
            g["functions"]["player.get_health"]["divide"] = json!(10);
        }),
        ("two items share a number", |g| {
            g["items"]["fable:iron_sword"]["raw"] = json!(POTION);
        }),
        ("remove calls add", |g| {
            g["functions"]["inventory.remove_item"] = g["functions"]["inventory.add_item"].clone();
        }),
    ];
    for (name, break_it) in faults {
        let mut gameplay = full_gameplay();
        break_it(&mut gameplay);
        assert!(
            (1..=200).any(|seed| compare(gameplay.clone(), seed).is_err()),
            "not noticed: {name}"
        );
    }
}

fn refusal(gameplay: Value) -> String {
    IdTable::from_json(&table_json(gameplay).to_string())
        .expect_err("the table should be refused")
        .to_string()
}

#[test]
fn the_strict_reader_refuses_recipes_that_cannot_be_right() {
    let functions = |name: &str, recipe: Value| json!({ "functions": { name: recipe } });
    let me = json!({ "object": [PLAYER] });
    let cases = [
        (
            functions("player.fly", field("character.health")),
            "does not know",
        ),
        (
            functions("player.get_health", field("character.nope")),
            "unknown ID",
        ),
        (
            functions("player.get_health", field(PLAYER)),
            "not a field_offset",
        ),
        (
            functions("player.get_health", field("player.inventory")),
            "cannot hold a number",
        ),
        (
            functions("player.get_god_mode", field("character.health")),
            "cannot hold a flag",
        ),
        (
            functions("inventory.get_count", field("player.gold")),
            "must be a call",
        ),
        (
            functions("player.set_health", field("character.health")),
            "needs player.get_max_health",
        ),
        (
            functions(
                "stats.get",
                call("character.apply_damage", json!([me, "stat"])),
            ),
            "cannot be passed",
        ),
        (
            functions("stats.get", call("game.set_stat", json!(["stat"]))),
            "takes 2 argument",
        ),
        (
            functions("stats.get", call("game.get_stat", json!([{ "int": 1 }]))),
            "never passes",
        ),
        (
            functions(
                "stats.set",
                call("game.set_stat", json!(["count", "value"])),
            ),
            "is not given",
        ),
        (
            functions("stats.get", call("game.nope", json!([]))),
            "unknown ID",
        ),
        (
            functions("stats.get", call(PLAYER, json!([]))),
            "no prototype",
        ),
        (
            functions(
                "player.get_damage_multiplier",
                call("game.get_player", json!([])),
            ),
            "returns Ptr",
        ),
        (
            functions(
                "player.get_health",
                json!({ "kind": "field", "object": [], "field": "character.health" }),
            ),
            "\"object\" is empty",
        ),
        (
            functions(
                "player.get_health",
                json!({ "kind": "field", "object": ["game.get_stat"], "field": "character.health" }),
            ),
            "take nothing and return a ptr",
        ),
        (
            functions(
                "player.get_health",
                json!({ "kind": "field", "object": [PLAYER, "player.gold"], "field": "character.health" }),
            ),
            "not a ptr field",
        ),
        (
            functions(
                "player.get_health",
                json!({ "kind": "field", "object": [PLAYER], "field": "character.health", "divide": 0 }),
            ),
            "at least 1",
        ),
        (
            functions(
                "player.get_health",
                json!({ "kind": "field", "object": [PLAYER], "field": "character.health", "x": 1 }),
            ),
            "unknown field",
        ),
        (
            json!({ "items": { "gold": field("player.gold") } }),
            "not a valid ID",
        ),
        (
            json!({ "items": { "fable:x": { "kind": "id", "raw": 1, "x": 1 } } }),
            "unknown field",
        ),
        (json!({ "recipes": {} }), "unknown field"),
    ];
    for (gameplay, want) in cases {
        let got = refusal(gameplay.clone());
        assert!(
            got.contains(want),
            "{gameplay}\n  want: {want}\n  got:  {got}"
        );
    }
}

#[test]
fn the_tolerant_reader_drops_only_what_it_must() {
    let mut gameplay = full_gameplay();
    // From a newer FableExt: a recipe kind and a function this build does not know.
    gameplay["functions"]["player.get_max_health"] = json!({ "kind": "hook", "id": "x" });
    gameplay["functions"]["player.fly"] = field("character.health");
    gameplay["stats"]["fable:will"] = json!({ "kind": "id", "raw": -1 });
    let mut table = table_json(gameplay);
    // And an ID it has to leave out, which `inventory.get_count` calls.
    table["ids"]["game.count_item"]["min_reader"] = json!(999);
    let (read, report) = IdTable::from_json_tolerant(&table.to_string()).unwrap();
    let dropped: Vec<&str> = report.skipped_gameplay.keys().map(String::as_str).collect();
    assert_eq!(
        dropped,
        [
            "functions.inventory.add_item",
            "functions.inventory.get_count",
            "functions.inventory.remove_item",
            "functions.player.fly",
            "functions.player.get_max_health",
            "functions.player.set_health",
            "functions.player.set_max_health",
            "stats.fable:will",
        ]
    );
    assert!(!report.is_clean());
    assert!(report
        .log_lines()
        .join("\n")
        .contains("8 gameplay recipe(s)"));
    let kept: Vec<&str> = read.gameplay.functions.keys().map(String::as_str).collect();
    assert_eq!(
        kept,
        [
            "player.get_damage_multiplier",
            "player.get_god_mode",
            "player.get_health",
            "player.set_damage_multiplier",
            "player.set_god_mode",
            "stats.get",
            "stats.set",
        ]
    );
    assert_eq!(read.gameplay.items.len(), 3);

    // A block that is not even an object costs the recipes, never the IDs.
    let (read, report) =
        IdTable::from_json_tolerant(&table_json(json!({ "functions": 3 })).to_string()).unwrap();
    assert!(read.gameplay.is_empty() && !read.ids.is_empty());
    assert_eq!(report.skipped_gameplay.len(), 1);
}

#[test]
fn recipes_survive_a_round_trip_and_old_tables_stay_as_they_were() {
    let table = IdTable::from_json(&table_json(full_gameplay()).to_string()).unwrap();
    let text = table.to_json().unwrap();
    assert_eq!(IdTable::from_json(&text).unwrap(), table);
    let (tolerant, report) = IdTable::from_json_tolerant(&text).unwrap();
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(tolerant, table);
    // Patch-day tools go through the anchors and must not lose the recipes.
    assert_eq!(table.with_anchors(&table.anchors()).unwrap(), table);
    assert!(!IdTable::new("fable")
        .to_json()
        .unwrap()
        .contains("gameplay"));
}

#[test]
fn an_unresolved_id_turns_off_its_recipes_only() {
    let game = FakeGame::new(full_gameplay());
    game.state.lock().unwrap().missing = vec!["character.max_health", "game.add_item"];
    let (table, off) = game.gameplay();
    let table = table.unwrap();
    let off_ops: Vec<GameplayOp> = GameplayOp::ALL
        .into_iter()
        .filter(|op| !table.supports(*op))
        .collect();
    assert_eq!(
        off_ops,
        [
            GameplayOp::SetHealth,
            GameplayOp::GetMaxHealth,
            GameplayOp::SetMaxHealth,
            GameplayOp::GameTimeHours,
        ]
    );
    assert!(off["functions.player.get_max_health"].contains("no signature matched"));
    assert!(off["functions.player.set_health"].contains("needs player.get_max_health"));
    let err = table.set_player_health(5.0).unwrap_err();
    assert!(
        matches!(err, BridgeError::GameplayUnavailable { .. }),
        "{err}"
    );
    // Gold is a field, so adding still works for it and only for it.
    assert_eq!(table.add_item("fable:gold", 5).unwrap(), 255);
    let err = table.add_item("fable:health_potion", 5).unwrap_err();
    assert!(err.to_string().contains("game.add_item"), "{err}");
    assert_eq!(table.item_count("fable:health_potion").unwrap(), 0);

    // With nothing left there is no bridge, and the reasons are still told.
    let game =
        FakeGame::new(json!({ "functions": { "player.get_health": field("character.health") } }));
    game.state.lock().unwrap().missing = vec![PLAYER];
    let (table, off) = game.gameplay();
    assert!(table.is_none());
    assert_eq!(off.len(), 1);
}

#[test]
fn a_game_without_a_player_gives_errors_and_never_calls() {
    let game = FakeGame::new(json!({
        "functions": {
            "player.get_health": field("character.health"),
            "player.set_god_mode": call("game.set_god", json!([{ "object": [PLAYER] }, "value"]))
        }
    }));
    let table = game.gameplay().0.unwrap();
    game.set_singleton(0);
    for err in [
        table.player_health().unwrap_err(),
        table.set_god_mode(true).unwrap_err(),
    ] {
        assert!(err.to_string().contains("empty right now"), "{err}");
    }
    // A pointer to nowhere is an error as well, not a crash.
    game.set_singleton(0x10);
    assert!(table.player_health().is_err());
    assert!(game.state.lock().unwrap().calls.is_empty());

    // The recipe follows the pointer on every call, so a reloaded save works again.
    game.set_singleton(PLAYER_ADDRESS);
    assert_eq!(table.player_health().unwrap(), 100.0);
}

#[test]
fn values_that_cannot_be_right_are_errors() {
    let game = FakeGame::new(full_gameplay());
    let table = game.gameplay().0.unwrap();
    game.set("character.health", FieldValue::Float(f64::NAN));
    assert!(table.player_health().is_err());
    // A 32-bit -1 read from the full return register.
    game.state
        .lock()
        .unwrap()
        .items
        .insert(i64::from(POTION), 0xFFFF_FFFF);
    assert!(table.item_count("fable:health_potion").is_err());
    assert!(table.add_item("fable:health_potion", 1).is_err());
    game.set("player.gold", FieldValue::Int(-5));
    assert!(table.add_item("fable:gold", 1).is_err());
    // A stack the game let grow past our limit is left alone, never cut down.
    game.set("player.gold", FieldValue::Int(5_000_000));
    assert_eq!(table.add_item("fable:gold", 1).unwrap(), 5_000_000);
    assert_eq!(table.remove_item("fable:gold", 1).unwrap(), 1);
}

#[test]
fn recipes_follow_the_layout_of_the_running_build() {
    let game = FakeGame::with_world(full_gameplay(), MockWorld::new(0x40, 0x28));
    let table = game.gameplay().0.unwrap();
    assert_eq!(table.player_health().unwrap(), 100.0);
    assert_eq!(table.item_count("fable:gold").unwrap(), 250);
}

#[test]
fn units_are_converted_both_ways() {
    let game = FakeGame::new(json!({
        "stats": {
            "fable:purse": {
                "kind": "field", "object": [PLAYER], "field": "player.gold", "divide": 100
            }
        }
    }));
    let table = game.gameplay().0.unwrap();
    assert_eq!(table.stat("fable:purse").unwrap(), 2.5);
    table.set_stat("fable:purse", 7.25).unwrap();
    assert_eq!(table.stat("fable:purse").unwrap(), 7.25);
    assert_eq!(table.known_stat_ids(), ["fable:purse"]);
}

#[test]
fn gameplay_ends_with_the_address_library() {
    let game = FakeGame::new(full_gameplay());
    let table = game.gameplay().0.unwrap();
    drop(game);
    let err = table.player_health().unwrap_err();
    assert!(err.to_string().contains("shutting down"), "{err}");
}

/// Stable stand-in for the `id_table` fuzz target: damaged tables never panic the tolerant
/// reader, and whatever it accepts passes the rules again and builds a bridge.
#[test]
fn damaged_tables_never_panic_the_reader() {
    let text = table_json(full_gameplay()).to_string();
    let words = [
        "\"value\"",
        "\"item\"",
        "null",
        "0",
        "-1",
        "{}",
        "[]",
        "\"\"",
        "1e999",
        "\"fable:gold\"",
        "\"player.inventory\"",
        "99999999999999999999",
    ];
    let mut accepted = 0;
    for seed in 1..=1500 {
        let mut rng = Rng(seed);
        let mut table: Value = serde_json::from_str(&text).unwrap();
        for _ in 0..=rng.below(3) {
            let word = words[rng.below(words.len() as u64) as usize];
            let Ok(new) = serde_json::from_str(word) else {
                continue;
            };
            let whole = rng.below(3) == 0 || table.get("gameplay").is_none();
            let mut at = if whole {
                &mut table
            } else {
                &mut table["gameplay"]
            };
            // Walk to a random place in the document and put the word there.
            loop {
                let len = match &*at {
                    Value::Object(m) => m.len(),
                    Value::Array(a) => a.len(),
                    _ => 0,
                } as u64;
                if len == 0 || rng.below(5) == 0 {
                    break;
                }
                let n = rng.below(len) as usize;
                at = match at {
                    Value::Object(m) => m.values_mut().nth(n).unwrap(),
                    Value::Array(a) => &mut a[n],
                    _ => unreachable!(),
                };
            }
            *at = new;
        }
        if let Ok((read, _)) = IdTable::from_json_tolerant(&table.to_string()) {
            accepted += 1;
            read.gameplay
                .validate(&read.ids)
                .unwrap_or_else(|why| panic!("seed {seed}: {why}"));
        }
    }
    assert!(accepted > 500, "only {accepted} damaged tables were read");
}

fn unchecked(gameplay: Value) -> Vec<String> {
    let table = IdTable::from_json(&table_json(gameplay).to_string()).unwrap();
    table.written_fields_without_cross_check()
}

#[test]
fn fields_that_recipes_write_need_two_signatures() {
    let field =
        |id: &str| json!({ "kind": "field", "object": ["world.player_singleton"], "field": id });

    // Reading alone does not need a cross-check. Setting does, and an item is always settable.
    let get = json!({ "functions": { "player.get_health": field("character.health") } });
    assert_eq!(unchecked(get), Vec::<String>::new());
    assert_eq!(
        unchecked(json!({ "items": { "fable:gold": field("player.gold") } })),
        ["player.gold"]
    );
    assert_eq!(
        MockWorld::table().written_fields_without_cross_check(),
        ["character.health", "character.max_health", "player.gold"]
    );

    // A pointer field on the way decides where the write lands too, also for a call.
    let through = json!({ "items": { "fable:gold": {
        "kind": "field",
        "object": ["world.player_singleton", "player.inventory"],
        "field": "inventory.count"
    } } });
    assert_eq!(unchecked(through), ["inventory.count", "player.inventory"]);
    let inventory = json!({ "object": ["world.player_singleton", "player.inventory"] });
    let count = json!({
        "kind": "call", "function": "game.count_item", "args": [inventory, "item"]
    });
    assert_eq!(
        unchecked(json!({ "functions": { "inventory.get_count": count } })),
        Vec::<String>::new()
    );
    let remove = json!({
        "kind": "call", "function": "game.remove_item", "args": [inventory, "item", "count"]
    });
    assert_eq!(
        unchecked(json!({ "functions": {
            "inventory.get_count": count, "inventory.remove_item": remove
        } })),
        ["player.inventory"]
    );

    // The same signature twice checks nothing. A different one does.
    let mut table = MockWorld::table();
    let signatures = &mut table.ids.get_mut("player.gold").unwrap().signatures;
    signatures.push(signatures[0].clone());
    assert!(table
        .written_fields_without_cross_check()
        .contains(&"player.gold".to_owned()));
    let other = table.ids["character.health"].signatures[0].clone();
    table.ids.get_mut("player.gold").unwrap().signatures[1] = other;
    assert!(!table
        .written_fields_without_cross_check()
        .contains(&"player.gold".to_owned()));
}

/// Some games keep the clock in the program's own data, as an hour and a minute.
#[test]
fn a_clock_in_the_programs_own_data_is_read() {
    let hour = json!({ "data": "game.hour", "type": "i32" });
    let minute = json!({ "data": "game.minute", "type": "i32", "divide": 60 });
    let recipe = |parts: Value| json!({ "kind": "global", "parts": parts });
    let game = FakeGame::new(json!({ "functions": {
        "world.game_time_hours": recipe(json!([hour, minute])),
    } }));
    let (bridge, off) = game.gameplay();
    assert!(off.is_empty(), "{off:?}");
    let bridge = bridge.unwrap();
    game.set_singleton(13 | 45 << 32);
    assert_eq!(bridge.game_time_hours().unwrap(), 13.75);

    // It cannot be written, and nothing but a number in the program's data will do.
    let bool_type = json!({ "data": "game.hour", "type": "bool" });
    let in_object = json!({ "data": "character.health", "type": "f32" });
    let no_divide = json!({ "data": "game.hour", "type": "i32", "divide": 0 });
    for (function, parts, why) in [
        ("player.set_health", json!([hour]), "only be read"),
        ("player.get_god_mode", json!([hour]), "only be read"),
        ("world.game_time_hours", json!([]), "empty"),
        ("world.game_time_hours", json!([bool_type]), "a number"),
        ("world.game_time_hours", json!([in_object]), "not a data ID"),
        ("world.game_time_hours", json!([no_divide]), "at least 1"),
    ] {
        let table = table_json(json!({ "functions": { function: recipe(parts) } }));
        let refused = IdTable::from_json(&table.to_string()).unwrap_err();
        assert!(refused.to_string().contains(why), "{refused}");
    }
}

/// The table gives only a clock. The jump comes from watching it.
#[test]
fn a_mapped_clock_reports_its_jumps() {
    let clock = json!({ "world.game_time_hours": {
        "kind": "field", "object": [PLAYER], "field": "player.gold", "divide": 3600
    } });
    let game = FakeGame::new(json!({ "functions": clock }));
    let table = game.gameplay().0.unwrap();
    let hour = |h: i64| game.set("player.gold", FieldValue::Int(h * 3600));
    let settle = || std::thread::sleep(std::time::Duration::from_millis(600));

    hour(30);
    assert!(table.take_time_skips().is_empty());
    hour(38);
    assert!(table.take_time_skips().is_empty(), "it may still be moving");
    settle();
    let skips = table.take_time_skips();
    assert_eq!(skips.len(), 1, "{skips:?}");
    assert_eq!((skips[0].from_hours, skips[0].to_hours), (30.0, 38.0));
    assert!(table.take_time_skips().is_empty());

    // Another save, with and without a menu in between.
    game.set_singleton(0);
    assert!(table.take_time_skips().is_empty());
    game.set_singleton(PLAYER_ADDRESS);
    hour(60);
    table.take_time_skips();
    table.forget_time_skips();
    hour(90);
    table.take_time_skips();
    settle();
    assert!(table.take_time_skips().is_empty());
}
