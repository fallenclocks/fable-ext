//! Value recipes (the ID table's `pipelines` block): the number mods see is the number the
//! game means, a change reaches the game in the game's own form, nothing is changed twice,
//! and one bad recipe never takes another one with it.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use fablex_addrlib::mockworld::{MockWorld, NPC_ADDRESS, PLAYER_ADDRESS};
use fablex_addrlib::{
    read_field, write_field, Addressing, FieldRef, FunctionPrototype, HookArgValue, HookError,
    IdTable, MockAddressing, ScriptHookInstall, ScriptedHookFn, ValueDecision, ValueFeed, ValueLaw,
};
use fablex_bridge_api::{FieldValue, HookValue, MemoryAccess};
use serde_json::{json, Value};
use HookArgValue::{Bool, Int, Ptr, Void, F32};

struct Game {
    mock: MockAddressing,
    table: IdTable,
    missing: Mutex<Vec<&'static str>>,
}

impl Addressing for Game {
    fn resolve_id(&self, id: &str) -> Result<u64, String> {
        if self.missing.lock().unwrap().contains(&id) {
            return Err("no signature matched".to_owned());
        }
        match id {
            "shop.price" => Ok(0x1000),
            "shop.sell_price" => Ok(0x2000),
            "shop.price_too" => Ok(0x1000),
            "fight.fill_hit" => Ok(0x3000),
            _ => self.mock.resolve_id(id),
        }
    }
    fn build_info(&self) -> Value {
        json!({})
    }
    fn prototype(&self, id: &str) -> Option<FunctionPrototype> {
        self.table.ids.get(id)?.prototype.clone()
    }
    fn field(&self, id: &str) -> Result<FieldRef, String> {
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
    fn unhook(&self, _: &str, _: u64) -> Result<(), HookError> {
        unreachable!()
    }
    fn unhook_all(&self, _: &str, _: fablex_bridge_api::ModSide) {}
}

type Context = BTreeMap<String, HookValue>;
type Rule = Box<dyn Fn(f64) -> ValueDecision + Send + Sync>;

/// Stands for the mods: one rule for every value, and what they were told.
struct Mods {
    rule: Rule,
    seen: Mutex<Vec<(f64, Context)>>,
    deaf: bool,
}

impl ValueLaw for Mods {
    fn listens(&self, _: &str) -> bool {
        !self.deaf
    }
    fn decide(&self, _: &str, base: f64, context: Context) -> ValueDecision {
        self.seen.lock().unwrap().push((base, context));
        (self.rule)(base)
    }
}

fn mods(rule: impl Fn(f64) -> ValueDecision + Send + Sync + 'static) -> Arc<Mods> {
    Arc::new(Mods {
        rule: Box::new(rule),
        seen: Mutex::default(),
        deaf: false,
    })
}

fn times(factor: f64) -> Arc<Mods> {
    mods(move |v| ValueDecision::Use(v * factor))
}

fn table_json(pipelines: Value) -> Value {
    let function = |args: &[&str], ret: &str| {
        json!({
            "kind": "function",
            "prototype": { "args": args, "return": ret },
            "signatures": [{ "kind": "string_ref", "string": "unused", "offset": 0 }]
        })
    };
    let mut table: Value = serde_json::from_str(&MockWorld::table().to_json().unwrap()).unwrap();
    let ids = &mut table["ids"];
    ids["shop.price"] = function(&["ptr", "int", "bool"], "int");
    ids["shop.price_too"] = function(&["ptr", "int", "bool"], "int");
    ids["shop.sell_price"] = function(&["int"], "f32");
    ids["fight.fill_hit"] = function(&["ptr"], "bool");
    table["gameplay"] =
        json!({ "items": { "fable:sword": { "kind": "id", "raw": 0xFFFF_FFF0u32 } } });
    table["pipelines"] = pipelines;
    table
}

fn game(pipelines: Value) -> Arc<Game> {
    Arc::new(Game {
        mock: MockAddressing::new(Arc::new(MockWorld::new(0, 0))),
        table: IdTable::from_json(&table_json(pipelines).to_string()).unwrap(),
        missing: Mutex::default(),
    })
}

fn feeds(game: &Arc<Game>) -> (Vec<Arc<ValueFeed>>, BTreeMap<String, String>) {
    let addressing: Arc<dyn Addressing> = Arc::clone(game) as _;
    let (pipelines, gameplay) = (game.table.pipelines.clone(), &game.table.gameplay);
    ValueFeed::all(&addressing, pipelines, gameplay)
}

/// The hook for the only recipe.
fn hook(game: &Arc<Game>, mods: &Arc<Mods>) -> ScriptedHookFn {
    let (feeds, off) = feeds(game);
    assert_eq!((feeds.len(), off.len()), (1, 0), "{off:?}");
    feeds[0].hook(Arc::clone(mods) as Arc<dyn ValueLaw>)
}

fn price(extra: Value) -> Value {
    let mut recipe = json!({ "function": "shop.price", "value": "return" });
    let extra = extra.as_object().unwrap().clone();
    recipe.as_object_mut().unwrap().extend(extra);
    json!({ "economy.price": [recipe] })
}

const PRICE_ARGS: [HookArgValue; 3] = [Ptr(PLAYER_ADDRESS), Int(7), Bool(true)];

#[test]
fn a_returned_price_is_read_and_written_in_the_width_of_the_game() {
    // An `int` return leaves the upper half of the register as it was.
    let dirty = 0x7FFF_0000_0000_0000u64 as i64;
    let g = game(price(json!({})));
    let m = times(1.5);
    assert_eq!(hook(&g, &m)(&PRICE_ARGS, &|_| Int(dirty | 100)), Int(150));
    let seen = m.seen.lock().unwrap();
    assert_eq!(seen[0].0, 100.0);
    assert_eq!(
        seen[0].1,
        BTreeMap::from([("base_price".to_owned(), HookValue::Int(100))])
    );

    // A value that nobody changed goes back as it came, leftovers included.
    let same = hook(&g, &times(1.0))(&PRICE_ARGS, &|_| Int(dirty | 100));
    assert_eq!(same, Int(dirty | 100));
    // -1 is a sign and not a price.
    let m = times(2.0);
    assert_eq!(
        hook(&g, &m)(&PRICE_ARGS, &|_| Int(0xFFFF_FFFF)),
        Int(0xFFFF_FFFF)
    );
    assert!(m.seen.lock().unwrap().is_empty());
    // Too much for the type gives its highest value and never wraps round.
    let g = game(price(json!({ "type": "u16" })));
    assert_eq!(
        hook(&g, &times(100.0))(&PRICE_ARGS, &|_| Int(60_000)),
        Int(65_535)
    );
}

#[test]
fn hundredths_stay_when_no_mod_changes_the_price() {
    let g = game(price(json!({ "divide": 100 })));
    let m = times(1.0);
    // Rounding is the seam's rule for the result, as the runtime applies it.
    let round = mods(|v| ValueDecision::Use(v.round()));
    assert_eq!(hook(&g, &round)(&PRICE_ARGS, &|_| Int(1_250)), Int(1_250));
    assert_eq!(hook(&g, &m)(&PRICE_ARGS, &|_| Int(1_200)), Int(1_200));
    assert_eq!(
        hook(&g, &times(2.0))(&PRICE_ARGS, &|_| Int(1_250)),
        Int(2_500)
    );
}

#[test]
fn context_says_what_the_table_knows_about_the_call() {
    let g = game(price(json!({ "context": {
        "shop_id": { "arg": 0, "read": { "field": "player.gold", "as": "id" } },
        "item_id": { "arg": 1, "as": "item" },
        "is_buying": { "arg": 2 },
        "reputation_modifier": { "arg": 1, "type": "u8", "names": { "240": "liked" } }
    } })));
    let m = times(1.0);
    let hook = hook(&g, &m);
    hook(&[Ptr(PLAYER_ADDRESS), Int(-16), Bool(false)], &|_| Int(5));
    // An object that is not there leaves its values out and changes nothing else.
    hook(&[Ptr(0), Int(3), Bool(true)], &|_| Int(5));
    let text = |t: &str| HookValue::String(t.to_owned());
    let seen = m.seen.lock().unwrap();
    let first = [
        ("base_price", HookValue::Int(5)),
        ("is_buying", HookValue::Bool(false)),
        ("item_id", text("fable:sword")),
        ("reputation_modifier", text("liked")),
        ("shop_id", text("250")),
    ];
    assert_eq!(seen[0].1, first.map(|(k, v)| (k.to_owned(), v)).into());
    let second = [
        ("base_price", HookValue::Int(5)),
        ("is_buying", HookValue::Bool(true)),
        ("item_id", text("3")),
        ("reputation_modifier", text("3")),
    ];
    assert_eq!(seen[1].1, second.map(|(k, v)| (k.to_owned(), v)).into());
}

fn damage(extra: Value) -> Value {
    let mut recipe = json!({
        "function": "character.apply_damage",
        "value": { "arg": 1 },
        "context": {
            "defender": { "arg": 0 },
            "defender_is_player": { "arg": 0, "is": ["world.player_singleton"] },
            "damage_kind": { "value": "any" }
        }
    });
    let extra = extra.as_object().unwrap().clone();
    recipe.as_object_mut().unwrap().extend(extra);
    json!({ "combat.damage": [recipe] })
}

#[test]
fn damage_changes_on_its_way_in_and_can_be_refused() {
    let g = game(damage(json!({})));
    let got = RefCell::new(Vec::new());
    let original = |args: &[HookArgValue]| {
        got.borrow_mut().push(args.to_vec());
        Void
    };
    let m = times(0.5);
    let half = hook(&g, &m);
    assert_eq!(half(&[Ptr(PLAYER_ADDRESS), F32(10.0)], &original), Void);
    half(&[Ptr(NPC_ADDRESS), F32(8.0)], &original);
    half(&[Ptr(NPC_ADDRESS), F32(f32::NAN)], &original);
    let refuse = mods(|_| ValueDecision::Refuse);
    hook(&g, &refuse)(&[Ptr(NPC_ADDRESS), F32(8.0)], &original);
    let sent: Vec<HookArgValue> = got.borrow().iter().map(|a| a[1]).collect();
    assert_eq!(sent[..2], [F32(5.0), F32(4.0)]);
    assert!(matches!(sent[2], F32(f) if f.is_nan()));
    assert_eq!(sent[3], F32(0.0), "no damage is how a hit is refused");
    let seen = m.seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].1["defender_is_player"], HookValue::Bool(true));
    assert_eq!(seen[1].1["defender_is_player"], HookValue::Bool(false));
    assert_eq!(seen[1].1["defender"], HookValue::Int(NPC_ADDRESS as i64));
    assert_eq!(
        seen[1].1["damage_kind"],
        HookValue::String("any".to_owned())
    );

    // A price has no such value unless the table gives one.
    let ask = |g: &Arc<Game>| hook(g, &refuse)(&PRICE_ARGS, &|_| Int(30));
    assert_eq!(ask(&game(price(json!({})))), Int(30));
    assert_eq!(ask(&game(price(json!({ "veto": -1 })))), Int(-1));
}

fn health(g: &Game, at: u64) -> f64 {
    match read_field(g, at, "character.health") {
        Ok(FieldValue::Float(f)) => f,
        other => panic!("{other:?}"),
    }
}

fn set_health(g: &Game, at: u64, value: f64) {
    write_field(g, at, "character.health", FieldValue::Float(value)).unwrap();
}

#[test]
fn a_number_inside_an_object_is_changed_for_one_call() {
    let hit = |after: bool| {
        json!({ "combat.damage": [{
            "function": "fight.fill_hit",
            "value": { "arg": 0, "field": "character.health", "after": after }
        }] })
    };
    // One hit object, used for three targets: each gets the same damage.
    let g = game(hit(false));
    set_health(&g, NPC_ADDRESS, 10.0);
    let double = hook(&g, &times(2.0));
    for _ in 0..3 {
        let during = std::cell::Cell::new(0.0);
        let done = double(&[Ptr(NPC_ADDRESS)], &|_| {
            during.set(health(&g, NPC_ADDRESS));
            Bool(true)
        });
        assert_eq!((done, during.get()), (Bool(true), 20.0));
        assert_eq!(health(&g, NPC_ADDRESS), 10.0);
    }
    // What the game writes there itself stays.
    double(&[Ptr(NPC_ADDRESS)], &|_| {
        set_health(&g, NPC_ADDRESS, 3.0);
        Bool(true)
    });
    assert_eq!(health(&g, NPC_ADDRESS), 3.0);

    // A function that fills the object in: the number is there afterwards, and stays.
    let g = game(hit(true));
    hook(&g, &times(2.0))(&[Ptr(NPC_ADDRESS)], &|_| {
        set_health(&g, NPC_ADDRESS, 7.0);
        Bool(true)
    });
    assert_eq!(health(&g, NPC_ADDRESS), 14.0);
    // Nothing to read is nothing to change, and the game still gets its call.
    assert_eq!(
        hook(&g, &times(2.0))(&[Ptr(0)], &|_| Bool(true)),
        Bool(true)
    );
}

#[test]
fn a_value_made_of_other_values_is_changed_once() {
    let g = game(json!({ "economy.price": [
        { "function": "shop.price", "value": "return" },
        { "function": "shop.sell_price", "value": "return" }
    ] }));
    let (all, _) = feeds(&g);
    let m = times(2.0);
    let [buy, sell] = [0, 1].map(|i| all[i].hook(Arc::clone(&m) as Arc<dyn ValueLaw>));
    // The buying price asks for the selling price and for the price of a part.
    let total = buy(&PRICE_ARGS, &|args| {
        let half = sell(&[Int(1)], &|_| F32(10.0));
        let part = buy(args, &|_| Int(5));
        assert_eq!((half, part), (F32(10.0), Int(5)));
        Int(15)
    });
    assert_eq!(total, Int(30));
    // On its own, each is changed.
    assert_eq!(sell(&[Int(1)], &|_| F32(10.0)), F32(20.0));

    // A hit that sets off another hit is two hits.
    let g = game(damage(json!({})));
    let hit = hook(&g, &times(2.0));
    let got = RefCell::new(Vec::new());
    hit(&[Ptr(NPC_ADDRESS), F32(1.0)], &|outer| {
        got.borrow_mut().push(outer[1]);
        hit(&[Ptr(PLAYER_ADDRESS), F32(3.0)], &|inner| {
            got.borrow_mut().push(inner[1]);
            Void
        })
    });
    assert_eq!(*got.borrow(), [F32(2.0), F32(6.0)]);
}

#[test]
fn a_seam_that_nobody_uses_costs_the_game_nothing() {
    let g = game(price(json!({})));
    let deaf = Arc::new(Mods {
        rule: Box::new(|_| panic!("nobody listens")),
        seen: Mutex::default(),
        deaf: true,
    });
    assert_eq!(hook(&g, &deaf)(&PRICE_ARGS, &|_| Int(9)), Int(9));
}

#[test]
fn what_is_missing_on_a_build_is_off_with_a_reason() {
    let two = json!({
        "economy.price": [
            { "function": "shop.price", "value": "return" },
            { "function": "shop.sell_price", "value": "return" },
            { "function": "shop.price_too", "value": "return" }
        ],
        "combat.damage": damage(json!({}))["combat.damage"]
    });
    let g = game(two);
    g.missing.lock().unwrap().push("shop.sell_price");
    let (on, off) = feeds(&g);
    let on: Vec<(&str, &str)> = on.iter().map(|f| (f.seam(), f.function())).collect();
    assert_eq!(
        on,
        [
            ("combat.damage", "character.apply_damage"),
            ("economy.price", "shop.price")
        ]
    );
    assert!(
        off["economy.price[1]"].contains("no signature matched"),
        "{off:?}"
    );
    assert!(
        off["economy.price[2]"].contains("same function as 'shop.price'"),
        "{off:?}"
    );
}

#[test]
fn wrong_recipes_are_refused_and_never_take_others_along() {
    let with = |recipe: Value| json!({ "economy.price": [recipe] });
    let context = |key: &str, source: Value| price(json!({ "context": { key: source } }));
    let arg = |value: Value| with(json!({ "function": "shop.price", "value": value }));
    let bad = [
        (
            json!({ "economy.tax": [{ "function": "shop.price", "value": "return" }] }),
            "does not know this value",
        ),
        (
            with(json!({ "function": "shop.nope", "value": "return" })),
            "unknown ID",
        ),
        (
            with(json!({ "function": "player.gold", "value": "return" })),
            "has no prototype",
        ),
        (
            with(json!({ "function": "fight.fill_hit", "value": "return" })),
            "not a number",
        ),
        (arg(json!({ "arg": 0 })), "not a number"),
        (arg(json!({ "arg": 3 })), "no argument 3"),
        (
            arg(json!({ "arg": 1, "field": "player.gold" })),
            "not a ptr",
        ),
        (
            arg(json!({ "arg": 0, "field": "player.inventory" })),
            "not a number",
        ),
        (
            arg(json!({ "arg": 0, "field": "player.gold", "path": ["player.gold"] })),
            "must be a ptr",
        ),
        (arg(json!({ "arg": 1, "after": true })), "need a \"field\""),
        (price(json!({ "type": "f32" })), "integer type"),
        (price(json!({ "divide": 0 })), "at least 1"),
        (
            json!({ "economy.job_reward": [{ "function": "shop.price", "value": "return", "veto": 0 }] }),
            "cannot refuse",
        ),
        (
            context("base_price", json!({ "arg": 1 })),
            "filled in by itself",
        ),
        (context("colour", json!({ "arg": 1 })), "has no \"colour\""),
        (
            context("item_id", json!({})),
            "either \"value\" alone or \"arg\"",
        ),
        (
            context("item_id", json!({ "arg": 1, "value": 3 })),
            "exclude each other",
        ),
        (
            context("item_id", json!({ "arg": 0, "as": "item" })),
            "not an int",
        ),
        (
            context(
                "item_id",
                json!({ "arg": 0, "as": "item", "read": { "field": "player.gold" } }),
            ),
            "inside \"read\" as well",
        ),
        (
            context(
                "item_id",
                json!({ "arg": 1, "read": { "field": "player.gold" } }),
            ),
            "not a ptr",
        ),
        (
            context("item_id", json!({ "arg": 2, "names": { "1": "a" } })),
            "plain int",
        ),
        (
            context(
                "shop_id",
                json!({ "arg": 0, "is": ["character.apply_damage"] }),
            ),
            "object path",
        ),
    ];
    let good = json!({ "function": "character.apply_damage", "value": { "arg": 1 } });
    for (pipelines, why) in bad {
        let mut table = table_json(pipelines);
        let err = IdTable::from_json(&table.to_string())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(why) && err.contains("pipelines."),
            "{why}: {err}"
        );

        table["pipelines"]["combat.damage"] = json!([good]);
        let (read, report) = IdTable::from_json_tolerant(&table.to_string()).unwrap();
        assert_eq!(
            read.pipelines.0.keys().collect::<Vec<_>>(),
            ["combat.damage"],
            "{why}"
        );
        assert_eq!(report.skipped_pipelines.len(), 1, "{report:?}");
        assert!(!report.is_clean() && report.log_lines()[0].contains("1 value recipe"));
    }

    // Two recipes for one function, and one written by a newer FableExt.
    let mut table = table_json(json!({ "economy.price": [
        { "function": "shop.price", "value": "return", "curve": 3 },
        { "function": "shop.price", "value": "return" },
        { "function": "shop.price", "value": "return" }
    ] }));
    let (read, report) = IdTable::from_json_tolerant(&table.to_string()).unwrap();
    assert_eq!(read.pipelines.0["economy.price"].len(), 1);
    let skipped: Vec<&String> = report.skipped_pipelines.keys().collect();
    assert_eq!(skipped, ["economy.price (shop.price)", "economy.price[0]"]);
    assert!(report.skipped_pipelines["economy.price (shop.price)"].contains("already has a recipe"));
    for junk in [
        json!(3),
        json!({ "economy.price": 3 }),
        json!({ "economy.price": [3] }),
    ] {
        table["pipelines"] = junk;
        let (read, report) = IdTable::from_json_tolerant(&table.to_string()).unwrap();
        assert!(read.pipelines.is_empty() && !report.is_clean());
    }
}

#[test]
fn a_table_with_values_reads_back_the_same_and_asks_for_a_cross_check() {
    let hit = json!({ "combat.damage": [{
        "function": "fight.fill_hit",
        "value": { "arg": 0, "path": ["player.inventory"], "field": "inventory.count" },
        "context": { "is_critical": { "value": false } }
    }] });
    let table = IdTable::from_json(&table_json(hit.clone()).to_string()).unwrap();
    let text = table.to_json().unwrap();
    assert_eq!(IdTable::from_json(&text).unwrap(), table);
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap()["pipelines"],
        hit
    );
    assert_eq!(
        table.written_fields_without_cross_check(),
        ["inventory.count", "player.inventory"]
    );
    assert!(!MockWorld::table().to_json().unwrap().contains("pipelines"));
}
