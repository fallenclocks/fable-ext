//! Adding IDs that another tool made for one build, such as `sledgehammer-discover library` or
//! `living-world ids`, to the ID table.
//!
//! The two can come from different evidence: the table from the code of the build before, the
//! IDs from what the objects in memory look like. So an ID that is in both is a check. When
//! they say different places, nothing is changed for it.
//!
//! The recipes that use the IDs come along: the gameplay functions, the items, and the lists of
//! residents and settlements. One that the table has already stays as it is.

use std::collections::{BTreeMap, BTreeSet};

use fablex_addrlib::{IdEntry, IdKind, IdTable, PeImage};

/// Most signatures that an ID ends up with.
const MOST_SIGNATURES: usize = 4;

/// What became of each ID.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergeReport {
    /// New in the table.
    pub added: BTreeSet<String>,
    /// The table had no offset for this build and has one now.
    pub found: BTreeSet<String>,
    /// Both have the same offset.
    pub agreed: BTreeSet<String>,
    /// Left as they were, with the reason. Recipes are here too, such as
    /// `gameplay.functions.player.get_health`.
    pub refused: BTreeMap<String, String>,
    /// Recipes that are new in the table.
    pub recipes: BTreeSet<String>,
}

/// Adds the IDs of `more` to `table`. `more` holds offsets for the build with the hash `sha`,
/// whose program file `image` is. Every signature is tried on it. A field or a global may come
/// without one. Then only its offset goes in, and other builds do not have the ID.
///
/// # Errors
/// When `more` is for another game or build, or the result is no valid table.
pub fn merge(
    table: &IdTable,
    more: &IdTable,
    sha: &str,
    image: &PeImage<'_>,
) -> Result<(IdTable, MergeReport), String> {
    if table.game != more.game {
        return Err(format!(
            "the new IDs are for '{}', and the table for '{}'",
            more.game, table.game
        ));
    }
    let build = more
        .builds
        .get(sha)
        .ok_or("the new IDs were made for another version of this program")?;
    let mut out = table.clone();
    let mut report = MergeReport::default();
    let known = table.builds.get(sha);
    let mut offsets = known.map_or_else(BTreeMap::new, |b| b.offsets.clone());
    for (id, entry) in &more.ids {
        let mut refuse = |why: String| {
            report.refused.insert(id.clone(), why);
        };
        let Some(&offset) = build.offsets.get(id) else {
            refuse("it has no offset for this build".to_owned());
            continue;
        };
        let wrong = (entry.signatures.iter()).find(|s| s.resolve(image) != Ok(offset));
        let bare = entry.signatures.is_empty() && entry.kind == IdKind::Function;
        if wrong.is_some() || bare {
            refuse(format!("its signatures do not all lead to {offset}"));
            continue;
        }
        let Some(before) = table.ids.get(id) else {
            out.ids.insert(id.clone(), entry.clone());
            offsets.insert(id.clone(), offset);
            report.added.insert(id.clone());
            continue;
        };
        if !same_thing(before, entry) {
            refuse("the table has another kind, module, owner or type for it".to_owned());
            continue;
        }
        if known.is_some_and(|b| b.held.contains(id)) {
            refuse("it is held on this build until someone settles it".to_owned());
            continue;
        }
        // Old signatures may have stopped working. One that works has a say.
        let says: BTreeSet<_> = (offsets.get(id).copied().into_iter())
            .chain(
                before
                    .signatures
                    .iter()
                    .filter_map(|s| s.resolve(image).ok()),
            )
            .collect();
        if let Some(other) = says.iter().find(|&&o| o != offset) {
            refuse(format!("the table says {other}, and the new ID {offset}"));
            continue;
        }
        if offsets.insert(id.clone(), offset).is_some() {
            report.agreed.insert(id.clone());
        } else {
            report.found.insert(id.clone());
        }
        // New ones take the place of those that find nothing here. Without new ones the old
        // stay: they may still find the field in another build, and do no harm in this one.
        let mut signatures = before.signatures.clone();
        if !entry.signatures.is_empty() {
            signatures.retain(|s| s.resolve(image).is_ok());
        }
        for signature in &entry.signatures {
            if signatures.len() < MOST_SIGNATURES && !signatures.contains(signature) {
                signatures.push(signature.clone());
            }
        }
        if let Some(entry) = out.ids.get_mut(id) {
            entry.signatures = signatures;
        }
    }
    let entry = out.builds.entry(sha.to_owned()).or_insert_with(|| {
        let mut new = build.clone();
        new.offsets.clear();
        new
    });
    entry.offsets = offsets;
    if entry.offsets.is_empty() && known.is_none() {
        out.builds.remove(sha);
    }
    out.validate().map_err(|e| e.to_string())?;
    recipes(&mut out, more, &mut report);
    if out != *table {
        out.table_version += 1;
    }
    Ok((out, report))
}

/// Adds the recipes of `more` that the table has not, each on its own, so that a bad one does
/// not stop the others.
fn recipes(out: &mut IdTable, more: &IdTable, report: &mut MergeReport) {
    let table = out.clone();
    let mut one = |name: String, is_there: Option<bool>, add: &dyn Fn(&mut IdTable)| {
        match is_there {
            Some(true) => return,
            Some(false) => {
                let why = "the table has another recipe for it".to_owned();
                report.refused.insert(name, why);
                return;
            }
            None => {}
        }
        let mut with = out.clone();
        add(&mut with);
        match with.validate() {
            Ok(()) => {
                *out = with;
                report.recipes.insert(name);
            }
            Err(why) => {
                report.refused.insert(name, why.to_string());
            }
        }
    };
    for (name, recipe) in &more.gameplay.functions {
        let there = table.gameplay.functions.get(name).map(|r| r == recipe);
        one(format!("gameplay.functions.{name}"), there, &|t| {
            t.gameplay.functions.insert(name.clone(), recipe.clone());
        });
    }
    for (name, item) in &more.gameplay.items {
        let there = table.gameplay.items.get(name).map(|i| i == item);
        one(format!("gameplay.items.{name}"), there, &|t| {
            t.gameplay.items.insert(name.clone(), item.clone());
        });
    }
    if let Some(list) = &more.records.residents {
        let there = table.records.residents.as_ref().map(|r| r == list);
        one("records.residents".to_owned(), there, &|t| {
            t.records.residents = Some(list.clone());
        });
    }
    if let Some(list) = &more.records.settlements {
        let there = table.records.settlements.as_ref().map(|r| r == list);
        one("records.settlements".to_owned(), there, &|t| {
            t.records.settlements = Some(list.clone());
        });
    }
}

fn same_thing(a: &IdEntry, b: &IdEntry) -> bool {
    (a.kind, &a.module, &a.field) == (b.kind, &b.module, &b.field)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fablex_addrlib::testing::{section_rva, Blob, PeBuilder, SCN_CODE};
    use fablex_addrlib::Rva;
    use serde_json::json;

    const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const OLD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    /// The first three read +0x130, +0x130 and +0x140. The last is nowhere.
    const PATTERNS: [&str; 4] = [
        "8B 81 ?? ?? ?? ?? 11 C3",
        "8B 81 ?? ?? ?? ?? 22 C3",
        "8B 81 ?? ?? ?? ?? 33 C3",
        "8B 81 ?? ?? ?? ?? 44 C3",
    ];

    fn program() -> Vec<u8> {
        let mut code = Blob::code(section_rva(0), 128);
        for (n, (low, mark)) in [(0x30, 0x11), (0x30, 0x22), (0x40, 0x33)]
            .into_iter()
            .enumerate()
        {
            code.put(32 * n, &[0x8B, 0x81, low, 1, 0, 0, mark, 0xC3]);
        }
        PeBuilder::new()
            .section(".text", SCN_CODE, code.bytes)
            .build_file()
    }

    /// A table with one ID: which patterns it has, and its offset on a build.
    fn table(id: &str, owner: &str, patterns: &[usize], build: (&str, &str)) -> IdTable {
        let signature = |&n: &usize| json!({ "kind": "field_disp", "pattern": PATTERNS[n], "disp_at": 2, "size": 4 });
        let signatures: Vec<_> = patterns.iter().map(signature).collect();
        let field = json!({ "owner": owner, "type": "i32" });
        let entry = json!({ "kind": "field_offset", "field": field, "signatures": signatures });
        let table = json!({
            "format": 1, "game": "fable", "table_version": 1,
            "ids": { id: entry },
            "builds": { build.0: { "offsets": { id: build.1 } } },
        });
        IdTable::from_json(&table.to_string()).unwrap()
    }

    fn try_it(before: &IdTable, more: &IdTable) -> (IdTable, MergeReport) {
        let file = program();
        let image = PeImage::from_file_bytes(&file).unwrap();
        merge(before, more, SHA, &image).unwrap()
    }

    #[test]
    fn a_new_id_is_added_with_its_offset() {
        let before = table("hero.age", "Hero", &[3], (OLD, "0x20"));
        let more = table("hero.gold", "Hero", &[0, 1], (SHA, "0x130"));
        let (after, report) = try_it(&before, &more);
        assert_eq!(report.added, ["hero.gold".to_owned()].into());
        assert_eq!(after.ids.len(), 2);
        assert_eq!(after.builds[SHA].offsets["hero.gold"], Rva(0x130));
        assert_eq!(after.table_version, 2);
        // Again it changes nothing.
        let (again, report) = try_it(&after, &more);
        assert_eq!((report.agreed.len(), again), (1, after));
    }

    #[test]
    fn a_known_id_is_found_on_the_new_build() {
        // Its old signature finds nothing any more.
        let before = table("hero.gold", "Hero", &[3], (OLD, "0x120"));
        let more = table("hero.gold", "Hero", &[0, 1], (SHA, "0x130"));
        let (after, report) = try_it(&before, &more);
        assert_eq!(report.found, ["hero.gold".to_owned()].into());
        assert_eq!(
            after.ids["hero.gold"].signatures,
            more.ids["hero.gold"].signatures
        );
        assert_eq!(after.builds[OLD], before.builds[OLD]);
        assert_eq!(after.builds[SHA].offsets["hero.gold"], Rva(0x130));
    }

    #[test]
    fn a_field_without_a_signature_goes_by_its_offset() {
        let more = table("hero.gold", "Hero", &[], (SHA, "0x130"));
        let (after, report) = try_it(&IdTable::new("fable"), &more);
        assert_eq!(report.added, ["hero.gold".to_owned()].into());
        assert_eq!(after.builds[SHA].offsets["hero.gold"], Rva(0x130));
        // One that the table has is found on the new build, and an old signature that works
        // still has a say.
        let old = table("hero.gold", "Hero", &[], (OLD, "0x120"));
        let (after, report) = try_it(&old, &more);
        assert_eq!(report.found, ["hero.gold".to_owned()].into());
        assert_eq!(after.builds[OLD], old.builds[OLD]);
        // One that finds nothing here stays for other builds.
        let old = table("hero.gold", "Hero", &[3], (OLD, "0x120"));
        let (after, report) = try_it(&old, &more);
        assert_eq!(report.found.len(), 1);
        assert_eq!(after.ids, old.ids);
        let astray = table("hero.gold", "Hero", &[2], (OLD, "0x120"));
        let (after, report) = try_it(&astray, &more);
        assert!(report.refused["hero.gold"].contains("0x140"));
        assert_eq!(after, astray);
    }

    #[test]
    fn a_disagreement_changes_nothing() {
        let more = table("hero.gold", "Hero", &[0, 1], (SHA, "0x130"));
        let mut held = table("hero.gold", "Hero", &[0], (OLD, "0x130"));
        let mut entry = held.builds[OLD].clone();
        entry.offsets.clear();
        entry.held.insert("hero.gold".to_owned());
        held.builds.insert(SHA.to_owned(), entry);
        for (before, why) in [
            // The signature reads another field now, or somebody wrote down another offset.
            (table("hero.gold", "Hero", &[2], (OLD, "0x120")), "0x140"),
            (table("hero.gold", "Hero", &[3], (SHA, "0x150")), "0x150"),
            (table("hero.gold", "Shop", &[0], (SHA, "0x130")), "owner"),
            (held, "held"),
        ] {
            let (after, report) = try_it(&before, &more);
            assert!(report.refused["hero.gold"].contains(why), "{report:?}");
            assert_eq!(after, before);
        }
    }

    #[test]
    fn ids_that_do_not_fit_the_program_are_refused() {
        let before = IdTable::new("fable");
        let wrong = table("hero.gold", "Hero", &[0, 2], (SHA, "0x130"));
        let (after, report) = try_it(&before, &wrong);
        assert!(report.refused["hero.gold"].contains("signatures"));
        assert_eq!(after, before);

        let file = program();
        let image = PeImage::from_file_bytes(&file).unwrap();
        let other = table("hero.gold", "Hero", &[0], (OLD, "0x130"));
        assert!(merge(&before, &other, SHA, &image).is_err());
        let game = IdTable::new("other");
        assert!(merge(&game, &wrong, SHA, &image).is_err());
    }

    #[test]
    fn recipes_come_with_their_ids() {
        // What a scan of a game with unreadable code gives: places, and no signature.
        let more = |field: &str, items: &str| {
            let table = json!({
                "format": 1, "game": "fable", "table_version": 1,
                "ids": {
                    "world.player": { "kind": "data", "signatures": [] },
                    "world.people": { "kind": "data", "signatures": [] },
                    "world.first": { "kind": "field_offset", "signatures": [],
                        "field": { "owner": "World", "type": "ptr" } },
                    "world.end": { "kind": "field_offset", "signatures": [],
                        "field": { "owner": "World", "type": "ptr" } },
                    "resident.id": { "kind": "field_offset", "signatures": [],
                        "field": { "owner": "Npc", "type": "u32" } },
                    "player.health": { "kind": "field_offset", "signatures": [],
                        "field": { "owner": "Hero", "type": "f32" } },
                },
                "builds": { SHA: { "exe_version": "", "offsets": {
                    "world.player": "0x3000", "world.people": "0x3008", "world.first": "0x20",
                    "world.end": "0x28", "resident.id": "0x8", "player.health": "0x10",
                } } },
                "gameplay": { "functions": { "player.get_health": { "kind": "field",
                    "object": ["world.player"], "field": field } } },
                "records": { "residents": { "id": "resident.id", "fields": {}, "list": {
                    "kind": "array", "object": ["world.people"], "items": items,
                    "end": "world.end" } } },
            });
            table.to_string()
        };
        let good = IdTable::from_json(&more("player.health", "world.first")).unwrap();
        let (after, report) = try_it(&IdTable::new("fable"), &good);
        assert_eq!(
            (report.added.len(), report.recipes.len()),
            (6, 2),
            "{report:?}"
        );
        assert!(report.refused.is_empty());
        assert_eq!(
            (&after.gameplay, &after.records),
            (&good.gameplay, &good.records)
        );
        let (again, report) = try_it(&after, &good);
        assert_eq!(
            (report.recipes.len(), report.refused.len(), again),
            (0, 0, after.clone())
        );

        // Another recipe for the same thing changes nothing.
        let mut other = good.clone();
        other.records.residents = None;
        let recipe = r#"{ "kind": "field", "object": ["world.people"], "field": "player.health" }"#;
        let recipe = serde_json::from_str(recipe).unwrap();
        let functions = &mut other.gameplay.functions;
        functions.insert("player.get_health".to_owned(), recipe);
        let (still, report) = try_it(&after, &other);
        assert!(report.refused["gameplay.functions.player.get_health"].contains("another"));
        assert_eq!(still, after);
    }

    #[test]
    fn a_function_needs_a_signature() {
        let bare = r#"{ "format": 1, "game": "fable", "table_version": 1,
            "ids": { "game.save_game": { "kind": "function", "signatures": [] } },
            "builds": { "SHA": { "offsets": { "game.save_game": "0x1000" } } } }"#;
        let bare = IdTable::from_json(&bare.replace("SHA", SHA));
        assert!(bare.unwrap_err().to_string().contains("signature"));
    }

    /// `data/wanted-ids.json` tells Sledgehammer what to look for in the game. What it finds is
    /// of no use when this table does not know the names.
    #[test]
    fn the_wanted_list_names_what_the_table_knows() {
        let text = include_str!("../../../../../data/wanted-ids.json");
        let wanted: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(wanted["schema"], "sledgehammer.wanted/1");
        assert_eq!(wanted["game"], "fable");
        let mut lists = BTreeSet::new();
        for thing in wanted["things"].as_object().unwrap().values() {
            lists.extend(thing["list"].as_str());
        }
        assert_eq!(lists, ["residents", "settlements"].into());
        for id in ["game.world_loaded", "game.save_game", "game.load_game"] {
            assert_eq!(wanted["functions"][id]["need"], "must");
        }
        let mut seen = 0;
        for (id, value) in wanted["values"].as_object().unwrap() {
            let recipe = json!({ "kind": "field", "object": ["world.root"], "field": id });
            let gameplay = match (value["reads"].as_str(), value["item"].as_str()) {
                (Some(name), _) => json!({ "functions": { name: recipe } }),
                (_, Some(name)) => json!({ "items": { name: recipe } }),
                _ => {
                    assert!(value["record"].is_string(), "{id} goes nowhere");
                    continue;
                }
            };
            let kind = match id.as_str() {
                "player.god_mode" => "bool",
                "player.gold" => "i32",
                _ => "f32",
            };
            let table = json!({
                "format": 1, "game": "fable", "table_version": 1,
                "ids": {
                    "world.root": { "kind": "data", "signatures": [] },
                    id: { "kind": "field_offset", "signatures": [],
                        "field": { "owner": "Hero", "type": kind } },
                },
                "builds": { SHA: { "offsets": { "world.root": "0x3000", id: "0x10" } } },
                "gameplay": gameplay,
            });
            let table = IdTable::from_json(&table.to_string());
            assert!(table.is_ok(), "{id}: {:?}", table.err());
            seen += 1;
        }
        assert_eq!(seen, 6);
    }
}
