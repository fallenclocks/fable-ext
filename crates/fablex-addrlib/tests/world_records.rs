//! Residents and settlements read through the ID table's `records` block, on hand-made
//! memory: every list and text layout, wrong recipes, and lists that cannot be right.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use fablex_addrlib::records::MAX_RECORDS;
use fablex_addrlib::{
    Addressing, FieldRef, HookError, IdTable, ScriptHookInstall, ScriptedHookFn, TableRecords,
};
use fablex_bridge_api::{
    BridgeError, FieldValue, MemoryAccess, RecordKind, RecordValue, WorldRecords,
};
use serde_json::{json, Value};

const BASE: u64 = 0x1000;
const WORLD: u64 = BASE;
const OWNER: u64 = BASE + 0x100;
const ITEMS: u64 = BASE + 0x200;
const RECORDS: u64 = BASE + 0x400;
const SIZE: u64 = 0x80;
const HOUSE: u64 = BASE + 0x800;
const TEXTS: u64 = BASE + 0x900;
/// The last 32 bytes of memory: text here ends at the edge of what can be read.
const EDGE: u64 = BASE + 0xFE0;

/// `field_offset` IDs: name, type, offset.
const FIELDS: [(&str, &str, u32); 17] = [
    ("owner.items", "ptr", 0x00),
    ("owner.count", "i32", 0x08),
    ("owner.end", "ptr", 0x10),
    ("owner.first", "ptr", 0x18),
    ("person.id", "u32", 0x00),
    ("person.job", "i32", 0x04),
    ("person.next", "ptr", 0x08),
    ("person.house", "ptr", 0x10),
    ("person.name", "u8", 0x18),
    ("person.opinion", "f32", 0x38),
    ("person.dead", "u8", 0x3C),
    ("person.alive", "bool", 0x3D),
    ("person.title", "ptr", 0x40),
    ("person.nick", "u16", 0x48),
    ("person.tag", "u8", 0x68),
    ("person.wage", "i32", 0x70),
    ("house.town", "u32", 0x04),
];

struct Memory(Mutex<Vec<u8>>);

impl Memory {
    fn put(&self, at: u64, bytes: &[u8]) {
        let at = (at - BASE) as usize;
        self.0.lock().unwrap()[at..at + bytes.len()].copy_from_slice(bytes);
    }
    fn ptr(&self, at: u64, to: u64) {
        self.put(at, &to.to_le_bytes());
    }
    /// Text the way Microsoft's `std::string` keeps it.
    fn std_string(&self, at: u64, text: &str, elsewhere: u64) {
        let capacity = if text.len() < 16 {
            self.put(at, text.as_bytes());
            15u64
        } else {
            self.ptr(at, elsewhere);
            self.put(elsewhere, text.as_bytes());
            31
        };
        self.ptr(at + 16, text.len() as u64);
        self.ptr(at + 24, capacity);
    }
}

impl MemoryAccess for Memory {
    fn read(&self, address: u64, out: &mut [u8]) -> Result<(), String> {
        let mem = self.0.lock().unwrap();
        let at = address
            .checked_sub(BASE)
            .map(|a| a as usize)
            .ok_or("unreadable")?;
        out.copy_from_slice(mem.get(at..at + out.len()).ok_or("unreadable")?);
        Ok(())
    }
    fn write(&self, _: u64, _: &[u8]) -> Result<(), String> {
        panic!("reading records must never write");
    }
}

struct Game {
    memory: Arc<Memory>,
    missing: Vec<&'static str>,
}

impl Addressing for Game {
    fn resolve_id(&self, id: &str) -> Result<u64, String> {
        (id == "world.people")
            .then_some(WORLD)
            .ok_or_else(|| format!("{id} is not an address"))
    }
    fn build_info(&self) -> Value {
        json!({})
    }
    fn field(&self, id: &str) -> Result<FieldRef, String> {
        let (_, ty, offset) = FIELDS
            .iter()
            .find(|(name, ..)| *name == id && !self.missing.contains(name))
            .ok_or_else(|| format!("{id} did not resolve"))?;
        Ok(FieldRef {
            offset: *offset,
            value_type: serde_json::from_value(json!(ty)).unwrap(),
        })
    }
    fn memory(&self) -> Option<Arc<dyn MemoryAccess>> {
        Some(Arc::clone(&self.memory) as _)
    }
    fn hook_native(&self, _: &str, _: u64, _: usize) -> Result<(u64, usize), HookError> {
        unreachable!()
    }
    fn hook_scripted(
        &self,
        _: &str,
        _: u64,
        _: usize,
        _: fablex_addrlib::FunctionPrototype,
        _: ScriptedHookFn,
    ) -> Result<ScriptHookInstall, HookError> {
        unreachable!()
    }
    fn unhook(&self, _: &str, _: u64) -> Result<(), HookError> {
        Ok(())
    }
    fn unhook_all(&self, _: &str, _: fablex_bridge_api::ModSide) {}
}

/// Three people: Ann (7) and Bartholomew (8) live in town 2, Cy (9) has no home.
fn game() -> Game {
    let m = Memory(Mutex::new(vec![0; 0x1000]));
    m.ptr(WORLD, OWNER);
    m.ptr(OWNER, ITEMS);
    m.put(OWNER + 8, &3i32.to_le_bytes());
    m.ptr(OWNER + 0x10, ITEMS + 24);
    m.ptr(OWNER + 0x18, RECORDS);
    m.put(HOUSE + 4, &2u32.to_le_bytes());
    let people = [
        (7u32, 3i32, "Ann", 12.5f32),
        (8, 4, "Bartholomew the Second", -3.0),
        (0xFFFF_FFFE, 99, "Cy", 0.0),
    ];
    for (i, (id, job, name, opinion)) in people.into_iter().enumerate() {
        let at = RECORDS + i as u64 * SIZE;
        m.ptr(ITEMS + i as u64 * 8, at);
        m.put(at, &id.to_le_bytes());
        m.put(at + 4, &job.to_le_bytes());
        m.ptr(at + 8, if i == 2 { 0 } else { at + SIZE });
        m.ptr(at + 0x10, if i == 2 { 0 } else { HOUSE });
        m.std_string(at + 0x18, name, TEXTS);
        m.put(at + 0x38, &opinion.to_le_bytes());
        m.put(at + 0x3C, &[u8::from(i == 1) * 5, u8::from(i != 1)]);
        m.ptr(at + 0x40, EDGE);
        for (k, unit) in "Ünit".encode_utf16().enumerate() {
            m.put(at + 0x48 + k as u64 * 2, &unit.to_le_bytes());
        }
        m.put(at + 0x68, b"tag\0junk");
        m.put(at + 0x70, &150i32.to_le_bytes());
    }
    // No zero at the end: the text runs up to the last readable byte.
    m.put(EDGE, "Master of the Hunt, Third Class!".as_bytes());
    Game {
        memory: Arc::new(m),
        missing: Vec::new(),
    }
}

fn residents() -> Value {
    json!({
        "list": { "kind": "array", "object": ["world.people"],
                  "items": "owner.items", "count": "owner.count" },
        "id": "person.id",
        "fields": {
            "name": { "field": "person.name", "as": "std_string" },
            "job": { "field": "person.job", "names": { "3": "baker", "4": "smith" } },
            "settlement": { "path": ["person.house"], "field": "house.town", "as": "id" },
            "opinion": { "field": "person.opinion" },
            "dead": { "field": "person.dead", "as": "flag" },
            "alive": { "field": "person.alive" },
            "text.nick": { "field": "person.nick", "as": "utf16" },
            "text.tag": { "field": "person.tag", "as": "utf8" },
            "wage": { "field": "person.wage", "divide": 100 }
        }
    })
}

fn table_json(records: Value) -> Value {
    let signature = json!([{ "kind": "string_ref", "string": "unused", "offset": 0 }]);
    let mut ids = serde_json::Map::new();
    ids.insert(
        "world.people".to_owned(),
        json!({ "kind": "data", "signatures": signature }),
    );
    for (name, ty, _) in FIELDS {
        ids.insert(
            name.to_owned(),
            json!({
                "kind": "field_offset",
                "field": { "owner": ".?AVPerson@@", "type": ty },
                "signatures": [{ "kind": "field_disp", "pattern": "48 8B 81 ?? ?? ?? ??",
                                 "offset": 0, "disp_at": 3, "size": 4 }]
            }),
        );
    }
    json!({ "format": 1, "game": "fable-mock", "table_version": 1,
            "ids": ids, "records": records })
}

fn table(records: Value) -> Result<IdTable, String> {
    IdTable::from_json(&table_json(records).to_string()).map_err(|e| e.to_string())
}

fn open(game: Game, residents: Value) -> (Arc<dyn Addressing>, TableRecords) {
    let table = table(json!({ "residents": residents })).unwrap();
    let addressing: Arc<dyn Addressing> = Arc::new(game);
    let (records, off) = TableRecords::new(&addressing, table.records);
    assert!(off.is_empty(), "{off:?}");
    (addressing, records.expect("residents are on"))
}

const KIND: RecordKind = RecordKind::Residents;

fn ids(records: &TableRecords, filter: Value) -> Vec<String> {
    let filter: BTreeMap<String, RecordValue> = serde_json::from_value(filter).unwrap();
    let all = records.records(KIND, &filter).unwrap();
    all.into_iter().map(|r| r.id).collect()
}

#[test]
fn a_record_has_its_values_in_every_layout() {
    let (_keep, r) = open(game(), residents());
    assert!(r.supports(KIND) && !r.supports(RecordKind::Settlements));
    assert_eq!(r.fields(KIND).len(), 9);
    let all = serde_json::to_value(r.records(KIND, &BTreeMap::new()).unwrap()).unwrap();
    assert_eq!(
        all[0],
        json!({ "id": "7", "fields": {
            "name": "Ann", "job": "baker", "settlement": "2", "opinion": 12.5,
            "dead": false, "alive": true, "text.nick": "Ünit", "text.tag": "tag", "wage": 1.5
        }})
    );
    assert_eq!(all[1]["fields"]["name"], "Bartholomew the Second");
    assert_eq!(all[1]["fields"]["dead"], true);
    // A job without a name is its number, and a resident without a home has no settlement.
    assert_eq!(all[2]["fields"]["job"], "99");
    assert_eq!(all[2]["fields"].get("settlement"), None);
    // A 32-bit ID is not sign-extended.
    assert_eq!(all[2]["id"], "4294967294");
}

#[test]
fn records_are_found_by_id_and_by_value() {
    let (_keep, r) = open(game(), residents());
    assert_eq!(r.record(KIND, "8").unwrap().unwrap().id, "8");
    for missing in ["10", "08", "", "Ann", "-1"] {
        assert_eq!(r.record(KIND, missing).unwrap(), None, "{missing}");
    }
    assert_eq!(ids(&r, json!({ "settlement": "2" })), ["7", "8"]);
    assert_eq!(ids(&r, json!({ "settlement": "2", "alive": true })), ["7"]);
    assert_eq!(ids(&r, json!({ "opinion": -3 })), ["8"]);
    assert!(matches!(
        r.records(
            KIND,
            &BTreeMap::from([("mood".to_owned(), RecordValue::Int(1))])
        ),
        Err(BridgeError::InvalidArgument {
            param: "filter",
            ..
        })
    ));
    assert!(matches!(
        r.records(RecordKind::Settlements, &BTreeMap::new()),
        Err(BridgeError::GameplayUnavailable {
            feature: "settlements",
            ..
        })
    ));
}

#[test]
fn every_kind_of_list_gives_the_same_people() {
    let array = |extra: Value| {
        let mut list =
            json!({ "kind": "array", "object": ["world.people"], "items": "owner.items" });
        list.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        list
    };
    let linked = json!({ "kind": "linked", "object": ["world.people"],
                         "first": "owner.first", "next": "person.next" });
    let people = ["7", "8", "4294967294"];
    let with = |list: Value| {
        let mut recipe = residents();
        recipe["list"] = list;
        recipe
    };

    let (_keep, r) = open(game(), with(array(json!({ "end": "owner.end" }))));
    assert_eq!(ids(&r, json!({})), people);
    let (_keep, r) = open(game(), with(linked.clone()));
    assert_eq!(ids(&r, json!({})), people);

    // A ring.
    let ring = game();
    ring.memory.ptr(RECORDS + 2 * SIZE + 8, RECORDS);
    let (_keep, r) = open(ring, with(linked));
    assert_eq!(ids(&r, json!({})), people);

    // The records themselves, side by side.
    let inline = game();
    inline.memory.ptr(OWNER, RECORDS);
    let list = array(json!({ "count": "owner.count", "stride": SIZE }));
    let (_keep, r) = open(inline, with(list));
    assert_eq!(ids(&r, json!({})), people);

    // A pool: the second place is free, whatever is left there.
    let pool = game();
    pool.memory.ptr(OWNER, RECORDS);
    pool.memory.ptr(OWNER + 0x10, ITEMS);
    pool.memory.put(ITEMS, &[0x03, 0x83, 0x01]);
    let list = |extra: Value| {
        let mut list = array(json!({ "count": "owner.count", "stride": SIZE }));
        let more = extra.as_object().unwrap().clone();
        list.as_object_mut().unwrap().extend(more);
        with(list)
    };
    let (_keep, r) = open(pool, list(json!({ "flags": "owner.end", "free": 128 })));
    assert_eq!(ids(&r, json!({})), ["7", "4294967294"]);
    let lost = game();
    lost.memory.ptr(OWNER, RECORDS);
    lost.memory.ptr(OWNER + 0x10, 0);
    let (_keep, r) = open(lost, list(json!({ "flags": "owner.end", "free": 128 })));
    assert!(
        r.records(KIND, &BTreeMap::new()).is_err(),
        "nobody knows who is there"
    );

    // An empty slot, and an entry the game marks as unused.
    let gaps = game();
    gaps.memory.ptr(ITEMS, 0);
    let mut recipe = residents();
    recipe["empty_id"] = json!(8);
    let (_keep, r) = open(gaps, recipe);
    assert_eq!(ids(&r, json!({})), ["4294967294"]);
}

#[test]
fn text_that_ends_at_the_edge_of_memory_is_read() {
    let mut recipe = residents();
    recipe["fields"] = json!({ "title": { "field": "person.title", "as": "utf8" } });
    let edge = game();
    // One byte less than what is left, then a zero.
    edge.memory.put(EDGE + 31, &[0]);
    let (_keep, r) = open(edge, recipe);
    assert_eq!(
        r.record(KIND, "7").unwrap().unwrap().fields["title"],
        RecordValue::Text("Master of the Hunt, Third Class".to_owned())
    );
}

#[test]
fn a_list_that_cannot_be_right_is_an_error_and_not_half_an_answer() {
    let broken = |change: &dyn Fn(&Memory)| {
        let game = game();
        change(&game.memory);
        let (_keep, r) = open(game, residents());
        match r.records(KIND, &BTreeMap::new()) {
            Err(BridgeError::GameplayUnavailable { reason, .. }) => reason,
            other => panic!("{other:?}"),
        }
    };
    let count = |n: i32| move |m: &Memory| m.put(OWNER + 8, &n.to_le_bytes());
    assert!(broken(&count(MAX_RECORDS as i32 + 1)).contains("cannot be right"));
    assert!(broken(&count(-1)).contains("cannot be right"));
    assert!(broken(&|m| m.put(RECORDS + SIZE, &7u32.to_le_bytes())).contains("have the ID 7"));
    assert!(broken(&|m| m.ptr(ITEMS + 8, 0xDEAD_0000)).contains("unreadable"));
    assert!(broken(&|m| m.ptr(WORLD, 0)).contains("no save is loaded"));

    // An empty list is fine, even without memory for it.
    let empty = game();
    empty.memory.put(OWNER, &[0; 16]);
    let (_keep, r) = open(empty, residents());
    assert_eq!(ids(&r, json!({})), Vec::<String>::new());

    // A chain that loops without coming back to its start.
    let mut recipe = residents();
    recipe["list"] = json!({ "kind": "linked", "object": ["world.people"],
                             "first": "owner.first", "next": "person.next" });
    let looped = game();
    looped.memory.ptr(RECORDS + 2 * SIZE + 8, RECORDS + SIZE);
    let (_keep, r) = open(looped, recipe);
    assert!(r.records(KIND, &BTreeMap::new()).is_err());
}

#[test]
fn tools_refuse_a_recipe_that_breaks_a_rule() {
    let refused = |pointer: &str, value: Value, expect: &str| {
        let mut recipe = residents();
        *recipe.pointer_mut(pointer).unwrap() = value;
        let err = table(json!({ "residents": recipe })).unwrap_err();
        assert!(err.contains(expect), "{pointer}: {err}");
    };
    refused("/id", json!("person.opinion"), "whole-number");
    refused("/id", json!("person.nothing"), "unknown ID");
    refused("/list/items", json!("owner.count"), "ptr");
    refused("/list/count", json!(null), "either");
    refused("/list/object", json!([]), "empty");
    let list = |extra: &str| -> Value {
        let list = r#"{ "kind": "array", "object": ["world.people"], "items": "owner.items", "#;
        serde_json::from_str(&format!("{list}{extra} }}")).unwrap()
    };
    for (extra, expect) in [
        (
            r#""count": "owner.count", "stride": 128, "free": 128"#,
            "go together",
        ),
        (
            r#""count": "owner.count", "flags": "owner.end", "free": 128"#,
            "stride",
        ),
        (
            r#""count": "owner.count", "stride": 128, "flags": "owner.end", "free": 0"#,
            "at least 1",
        ),
        (
            r#""count": "owner.count", "stride": 128, "flags": "owner.count", "free": 1"#,
            "ptr",
        ),
    ] {
        refused("/list", list(extra), expect);
    }
    refused("/fields/name/as", json!("std_wstring"), "cannot be read");
    refused(
        "/fields/opinion/field",
        json!("person.house"),
        "cannot be read",
    );
    refused("/fields/settlement/path", json!(["person.job"]), "ptr");
    refused("/fields/wage/divide", json!(0), "divide");
    refused(
        "/fields/job",
        json!({ "field": "person.opinion", "names": { "1": "x" } }),
        "names",
    );
    for name in ["id", "Name", "a.b.c", "", "text"] {
        let mut recipe = residents();
        recipe["fields"][name] = json!({ "field": "person.job" });
        assert!(table(json!({ "residents": recipe })).is_err(), "{name:?}");
    }
    assert!(table(json!({ "weather": residents() })).is_err());
}

#[test]
fn a_part_that_cannot_work_never_takes_the_rest_with_it() {
    // From a newer FableExt: an unknown meaning, an unknown list, an unknown kind.
    let mut recipe = residents();
    recipe["fields"]["mood"] = json!({ "field": "person.job", "as": "emotion" });
    recipe["fields"]["name"]["field"] = json!("person.nothing");
    let text = table_json(json!({
        "residents": recipe,
        "settlements": { "list": { "kind": "hash_map" }, "id": "house.town" },
        "weather": {}
    }))
    .to_string();
    let (read, report) = IdTable::from_json_tolerant(&text).unwrap();
    let dropped: Vec<&str> = report.skipped_records.keys().map(String::as_str).collect();
    assert_eq!(dropped, ["residents.mood", "residents.name", "settlements"]);
    assert!(!report.is_clean() && report.log_lines().len() == 1);
    assert_eq!(read.records.residents.as_ref().unwrap().fields.len(), 8);
    // What was kept is a table the tools accept, and survives a round trip.
    assert_eq!(IdTable::from_json(&read.to_json().unwrap()).unwrap(), read);

    // On this build one field is missing, then the ID itself.
    let mut partial = game();
    partial.missing = vec!["house.town"];
    let addressing: Arc<dyn Addressing> = Arc::new(partial);
    let (records, off) = TableRecords::new(&addressing, read.records.clone());
    assert!(off["residents.settlement"].contains("house.town"));
    assert_eq!(records.unwrap().fields(KIND).len(), 7);

    let mut none = game();
    none.missing = vec!["person.id"];
    let addressing: Arc<dyn Addressing> = Arc::new(none);
    let (records, off) = TableRecords::new(&addressing, read.records);
    assert!(records.is_none() && off["residents"].contains("person.id"));
}

#[test]
fn the_fixture_reads_like_the_real_field_accessor() {
    let game = game();
    assert_eq!(
        fablex_addrlib::read_field(&game, RECORDS, "person.opinion"),
        Ok(FieldValue::Float(12.5))
    );
}
