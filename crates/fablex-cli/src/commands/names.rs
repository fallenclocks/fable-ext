//! `fablex names`: names of the game's own content as editor suggestions for Lua mods.
//!
//! A list of rules says where the game keeps the names of its items, quests and so on. The
//! command reads those places in the author's own copy of the game and writes the names to
//! `.fablex/types/local/game_names.lua`, which the Lua language server reads like the API types.
//!
//! The names belong to the game. The file stays on the author's PC: its folder tells Git to
//! ignore it, and `fablex pack` leaves `.fablex/` out. The rules in this repository only say
//! where to look and hold no names.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use fablex_bridge_api::gameplay::{validate_gameplay_id, BASE_GAME_NAMESPACE};
use fablex_bxml::TextXml;
use fablex_formats::bxml::{BxmlDocument, BxmlNode};
use fablex_formats::str_table::StrTable;
use fablex_formats::visit_slt_text;
use fablex_scene::check::GameOriginal;
use serde::{Deserialize, Serialize};

use crate::cli::NamesArgs;
use crate::commands::check::game_files;
use crate::commands::sync_sdk::{write_lf, write_lua_types};

/// Schema of the JSON reports.
pub const NAMES_SCHEMA: &str = "fablex.names/1";
/// Where Fable keeps its names. Empty until the game is out and somebody has looked.
const BUILT_IN_RULES: &str = include_str!("../../../../data/game-names.json");
const NAMES_DIR: &str = ".fablex/types/local";
const NAMES_FILE: &str = "game_names.lua";
/// A longer value is a text, not a name.
const MAX_NAME_BYTES: usize = 128;
/// Places that `--find` shows.
const MAX_PLACES: usize = 40;
/// Problems that are printed one by one. A game can have thousands of unreadable files.
const MAX_PROBLEMS: usize = 10;
/// Values that `--find` shows for each place.
const MAX_EXAMPLES: usize = 3;

/// What a name stands for. Each kind has its own type in the Lua API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Item,
    Stat,
    Quest,
    Template,
}

impl Kind {
    fn lua_type(self) -> &'static str {
        match self {
            Self::Item => "FablexItemId",
            Self::Stat => "FablexStatId",
            Self::Quest => "FablexQuestId",
            Self::Template => "FablexTemplateId",
        }
    }

    fn plural(self) -> &'static str {
        match self {
            Self::Item => "items",
            Self::Stat => "stats",
            Self::Quest => "quests",
            Self::Template => "templates",
        }
    }

    /// The name as Lua takes it. Items and stats have FableExt IDs, the others the game's names.
    fn id(self, name: &str, prefix: &str) -> Option<String> {
        match self {
            Self::Item | Self::Stat => {
                let short = snake_case(name.strip_prefix(prefix).unwrap_or(name));
                let id = format!("{BASE_GAME_NAMESPACE}:{short}");
                validate_gameplay_id("name", &id).ok().map(|()| id)
            }
            Self::Quest | Self::Template => Some(name.to_owned()),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RulesFile {
    schema_version: u32,
    names: Vec<Rule>,
}

/// One place where the game keeps names.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    kind: Kind,
    /// The end of the file's path. `*` stands for any text.
    file: String,
    /// Only names that start with this. Item and stat IDs leave it out.
    #[serde(default)]
    prefix: String,
    /// For `.bxml` and `.xml` files.
    tag: Option<String>,
    attribute: Option<String>,
    /// For `.slt` databases.
    table: Option<String>,
    column: Option<String>,
}

/// The part of a file that holds a rule's names.
#[derive(Debug, Clone, Copy)]
enum Place<'a> {
    Attribute { tag: &'a str, attribute: &'a str },
    Column { table: &'a str, column: &'a str },
    StringKeys,
}

impl Rule {
    fn place(&self) -> Result<Place<'_>, String> {
        match (&self.tag, &self.attribute, &self.table, &self.column) {
            (Some(tag), Some(attribute), None, None) => Ok(Place::Attribute { tag, attribute }),
            (None, None, Some(table), Some(column)) => Ok(Place::Column { table, column }),
            (None, None, None, None) => Ok(Place::StringKeys),
            _ => Err(format!(
                "the rule for '{}' needs `tag` and `attribute`, or `table` and `column`, or none \
                 of them for the keys of a .str file",
                self.file
            )),
        }
    }

    fn fits(&self, path: &str) -> bool {
        let pattern = self.file.replace('\\', "/").to_ascii_lowercase();
        matches(&pattern, path) || matches(&format!("*/{pattern}"), path)
    }
}

/// Whether `pattern` fits all of `text`. `*` stands for any text, also with slashes in it.
fn matches(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = text.strip_prefix(first) else {
        return false;
    };
    let mut parts: Vec<&str> = parts.collect();
    let Some(last) = parts.pop() else {
        return rest.is_empty();
    };
    for part in parts {
        let Some(at) = rest.find(part) else {
            return false;
        };
        rest = &rest[at + part.len()..];
    }
    rest.ends_with(last)
}

/// `HealthPotion`, `HEALTH_POTION` and `Health Potion` all become `health_potion`.
fn snake_case(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::with_capacity(name.len() + 4);
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_ascii_alphanumeric() {
            if !out.is_empty() && !out.ends_with('_') {
                out.push('_');
            }
            continue;
        }
        let before = i.checked_sub(1).map(|p| chars[p]);
        let next_is_lower = chars.get(i + 1).is_some_and(char::is_ascii_lowercase);
        let new_word = c.is_ascii_uppercase()
            && before.is_some_and(|b| {
                b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || (b.is_ascii_uppercase() && next_is_lower)
            });
        if new_word && !out.ends_with('_') {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out.truncate(out.trim_end_matches('_').len());
    out
}

/// A value of one of the game's files and where it stands.
struct Value<'a> {
    /// Tag and attribute, table and column, or nothing for a string table.
    place: Option<(&'a str, &'a str)>,
    /// The attribute, the cell or the string's key.
    name: &'a str,
    /// The text that a string table shows for the key.
    text: Option<&'a str>,
}

/// Calls `visit` for every value of a file. `wanted` picks the columns of a database, which are
/// slow to read.
fn read_values(
    bytes: &[u8],
    path: &str,
    wanted: &dyn Fn(&str, &str) -> bool,
    visit: &mut dyn FnMut(&Value<'_>),
) -> Result<(), String> {
    if path.ends_with(".slt") {
        return visit_slt_text(bytes, wanted, &mut |table, column, name| {
            visit(&Value {
                place: Some((table, column)),
                name,
                text: None,
            });
        })
        .map_err(|e| e.to_string());
    }
    if path.ends_with(".str") {
        let table = StrTable::from_bytes(bytes).map_err(|e| e.to_string())?;
        for entry in &table.entries {
            // Without a key there is only a number.
            if let Some(name) = &entry.key {
                visit(&Value {
                    place: None,
                    name,
                    text: Some(&entry.value),
                });
            }
        }
        return Ok(());
    }
    if TextXml::is_likely(bytes) {
        for (tag, attribute, name) in TextXml::parse(bytes)?.values() {
            visit(&Value {
                place: Some((tag, attribute)),
                name,
                text: None,
            });
        }
        return Ok(());
    }
    let document = BxmlDocument::from_bytes(bytes).map_err(|e| e.to_string())?;
    let mut nodes: Vec<&BxmlNode> = vec![&document.root];
    while let Some(node) = nodes.pop() {
        for attribute in &node.attributes {
            visit(&Value {
                place: Some((&node.tag, &attribute.name)),
                name: &attribute.value,
                text: None,
            });
        }
        nodes.extend(&node.children);
    }
    Ok(())
}

/// ID in Lua -> the game's own names for it.
type Names = BTreeMap<String, BTreeSet<String>>;

#[derive(Debug, Serialize)]
struct Problem {
    file: String,
    reason: String,
}

#[derive(Debug, Default)]
struct Found {
    names: BTreeMap<Kind, Names>,
    /// Values that cannot be a name, for example because they hold a quote.
    skipped: usize,
    problems: Vec<Problem>,
}

/// Reads a file with this path and these bytes.
type ReadFile<'a> = dyn FnMut(&str, &[u8]) -> Result<(), String> + 'a;

/// The files of the game that `fits` picks, one at a time. Gives back what could not be read.
fn for_each_file(
    game: &Path,
    mod_dir: &Path,
    fits: &dyn Fn(&str) -> bool,
    read: &mut ReadFile<'_>,
) -> Result<Vec<Problem>, String> {
    let files = game_files(game, mod_dir)?.with_extensions(vec!["slt"]);
    let (list, complete) = files.list();
    let mut problems = Vec::new();
    if !complete {
        problems.push(Problem {
            file: game.display().to_string(),
            reason: "the search took too long, so some files are missing".to_owned(),
        });
    }
    for file in list.iter().filter(|f| fits(&f.path)) {
        let result = match files.read_listed(file) {
            GameOriginal::Found(bytes) => read(&file.path, &bytes),
            GameOriginal::Unusable(reason) => Err(reason),
            GameOriginal::Missing => Err("the file is gone".to_owned()),
        };
        if let Err(reason) = result {
            problems.push(Problem {
                file: file.path.clone(),
                reason,
            });
        }
    }
    Ok(problems)
}

fn collect(game: &Path, mod_dir: &Path, rules: &[(&Rule, Place<'_>)]) -> Result<Found, String> {
    let mut found = Found::default();
    let mut seen = vec![false; rules.len()];
    let problems = for_each_file(
        game,
        mod_dir,
        &|path| rules.iter().any(|(rule, _)| rule.fits(path)),
        &mut |path, bytes| {
            let here: Vec<usize> = (0..rules.len())
                .filter(|&i| rules[i].0.fits(path))
                .collect();
            let fits_place = |place: Place<'_>, value: Option<(&str, &str)>| match place {
                Place::Attribute { tag, attribute } => value == Some((tag, attribute)),
                // SQLite does not tell upper and lower case apart in these names.
                Place::Column { table, column } => value.is_some_and(|(t, c)| {
                    t.eq_ignore_ascii_case(table) && c.eq_ignore_ascii_case(column)
                }),
                Place::StringKeys => value.is_none(),
            };
            read_values(
                bytes,
                path,
                &|table, column| {
                    here.iter()
                        .any(|&i| fits_place(rules[i].1, Some((table, column))))
                },
                &mut |value| {
                    for &i in &here {
                        let (rule, place) = rules[i];
                        if !fits_place(place, value.place) || !value.name.starts_with(&rule.prefix)
                        {
                            continue;
                        }
                        let id = is_plain(value.name)
                            .then(|| rule.kind.id(value.name, &rule.prefix))
                            .flatten();
                        let Some(id) = id else {
                            found.skipped += 1;
                            continue;
                        };
                        seen[i] = true;
                        let names = found.names.entry(rule.kind).or_default();
                        names.entry(id).or_default().insert(value.name.to_owned());
                    }
                },
            )
        },
    )?;
    for ((rule, _), _) in rules.iter().zip(seen).filter(|(_, seen)| !seen) {
        found.problems.push(Problem {
            file: rule.file.clone(),
            reason: format!("no {} found with this rule", rule.kind.plural()),
        });
    }
    found.problems.extend(problems);
    Ok(found)
}

/// Whether `name` can stand in the Lua file as it is.
fn is_plain(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= MAX_NAME_BYTES
        && !name.contains(|c: char| c.is_control() || matches!(c, '"' | '\'' | '\\' | '`'))
}

fn lua_file(names: &BTreeMap<Kind, Names>) -> String {
    let mut lua = String::from(
        "---@meta\n\
         -- Names from your copy of the game, for suggestions in the editor. Written by\n\
         -- `fablex names`. Keep this file on your PC: the names belong to the game.\n\
         ---@diagnostic disable: duplicate-doc-alias\n",
    );
    for (kind, ids) in names {
        // `string` first: a mod's own IDs stay valid.
        let _ = write!(lua, "\n---@alias {} string\n", kind.lua_type());
        for (id, originals) in ids {
            let _ = write!(lua, "---| '\"{id}\"'");
            if originals.len() > 1 || !originals.contains(id) {
                let originals: Vec<&str> = originals.iter().map(String::as_str).collect();
                let _ = write!(lua, " # In the game's files: {}", originals.join(", "));
            }
            lua.push('\n');
        }
    }
    lua
}

fn parse_rules(raw: &str) -> Result<Vec<Rule>, String> {
    let file: RulesFile = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    if file.schema_version != 1 {
        return Err(format!(
            "`schema_version` is {}, but this fablex knows only 1",
            file.schema_version
        ));
    }
    Ok(file.names)
}

/// Runs `fablex names`.
///
/// # Errors
/// When there are no rules, no names, or a folder or file cannot be used.
pub fn execute(args: &NamesArgs) -> Result<ExitCode, String> {
    if let Some(text) = &args.find {
        return find(&args.game, text, args.json);
    }
    let mod_dir = args.dir.clone().unwrap_or_else(|| PathBuf::from("."));
    if !mod_dir.join("manifest.json").is_file() {
        return Err(format!(
            "'{}' has no manifest.json. Give the folder of your mod",
            mod_dir.display()
        ));
    }
    let rules = match &args.rules {
        Some(path) => {
            let raw = fs::read_to_string(path)
                .map_err(|e| format!("cannot read '{}': {e}", path.display()))?;
            parse_rules(&raw).map_err(|e| format!("'{}': {e}", path.display()))?
        }
        None => parse_rules(BUILT_IN_RULES).map_err(|e| format!("built-in rules: {e}"))?,
    };
    if rules.is_empty() {
        return Err(if args.rules.is_some() {
            "the rules file lists no places to read names from".to_owned()
        } else {
            "this version of fablex does not know yet where the game keeps its names. Look for a \
             name you know with --find, write a rule for that place and pass it with --rules"
                .to_owned()
        });
    }
    let rules = rules
        .iter()
        .map(|rule| Ok((rule, rule.place()?)))
        .collect::<Result<Vec<_>, String>>()?;

    let found = collect(&args.game, &mod_dir, &rules)?;
    let ok = !found.names.is_empty();
    let file = mod_dir.join(NAMES_DIR).join(NAMES_FILE);
    if ok {
        // Mods from an older fablex have API types that do not use the names yet.
        write_lua_types(&mod_dir)?;
        let dir = mod_dir.join(NAMES_DIR);
        fs::create_dir_all(&dir)
            .map_err(|e| format!("failed to create '{}': {e}", dir.display()))?;
        write_lf(&dir.join(".gitignore"), "*\n")?;
        write_lf(&file, &lua_file(&found.names))?;
    }

    if args.json {
        let counts: BTreeMap<&str, usize> = found
            .names
            .iter()
            .map(|(kind, ids)| (kind.plural(), ids.len()))
            .collect();
        print_json(&serde_json::json!({
            "schema": NAMES_SCHEMA,
            "ok": ok,
            "file": ok.then(|| file.display().to_string()),
            "names": counts,
            "skipped": found.skipped,
            "problems": found.problems,
        }))?;
    } else {
        for (kind, ids) in &found.names {
            println!("{}: {}", kind.plural(), ids.len());
        }
        if found.skipped > 0 {
            println!("left out, not usable as a name: {}", found.skipped);
        }
        print_problems(&found.problems);
        if ok {
            println!("Written to {}", file.display());
            println!("Keep that file on your PC: the names belong to the game.");
            if !mod_dir.join(".luarc.json").is_file() {
                println!(
                    "This mod has no .luarc.json, so your editor may not look there. Add \
                     \".fablex/types\" to `workspace.library`."
                );
            }
        } else {
            println!("No names found. Nothing was written.");
        }
    }
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

/// Values that hold the text of `--find`, at one place of one file.
#[derive(Debug, Serialize)]
struct Hits {
    file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attribute: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    table: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    column: Option<String>,
    count: usize,
    examples: Vec<String>,
}

fn find(game: &Path, text: &str, json: bool) -> Result<ExitCode, String> {
    let needle = text.to_lowercase();
    if needle.trim().is_empty() {
        return Err("--find needs a text to look for".to_owned());
    }
    let mut hits: Vec<Hits> = Vec::new();
    let has = |value: &str| value.to_lowercase().contains(&needle);
    let no_mod = game.join("FableExtMods");
    let problems = for_each_file(game, &no_mod, &|_| true, &mut |path, bytes| {
        // Place -> number of values and some of them.
        let mut here = BTreeMap::<Option<(String, String)>, (usize, Vec<String>)>::new();
        let result = read_values(bytes, path, &|_, _| true, &mut |value| {
            if !has(value.name) && !value.text.is_some_and(has) {
                return;
            }
            let place = value.place.map(|(a, b)| (a.to_owned(), b.to_owned()));
            let (count, examples) = here.entry(place).or_default();
            *count += 1;
            let shown = value.text.map_or_else(
                || shorten(value.name),
                |text| format!("{} = {}", shorten(value.name), shorten(text)),
            );
            if examples.len() < MAX_EXAMPLES && !examples.contains(&shown) {
                examples.push(shown);
            }
        });
        let database = path.ends_with(".slt");
        hits.extend(here.into_iter().map(|(place, (count, examples))| {
            let (first, second) = place.unzip();
            let (tag, attribute, table, column) = if database {
                (None, None, first, second)
            } else {
                (first, second, None, None)
            };
            Hits {
                file: path.to_owned(),
                tag,
                attribute,
                table,
                column,
                count,
                examples,
            }
        }));
        result
    })?;

    if json {
        print_json(&serde_json::json!({
            "schema": NAMES_SCHEMA,
            "ok": true,
            "places": hits,
            "problems": problems,
        }))?;
        return Ok(ExitCode::SUCCESS);
    }
    for hit in hits.iter().take(MAX_PLACES) {
        println!("{}", hit.file);
        match (&hit.tag, &hit.attribute, &hit.table, &hit.column) {
            (Some(tag), Some(attribute), ..) => println!("  tag {tag}, attribute {attribute}"),
            (.., Some(table), Some(column)) => println!("  table {table}, column {column}"),
            _ => println!("  string keys"),
        }
        println!("  {} found: {}", hit.count, hit.examples.join(" | "));
    }
    if hits.len() > MAX_PLACES {
        println!(
            "{} more places. Use a longer text, or --json for all of them.",
            hits.len() - MAX_PLACES
        );
    }
    if hits.is_empty() {
        println!("Not found in the files that fablex can read.");
    }
    print_problems(&problems);
    Ok(ExitCode::SUCCESS)
}

/// One line of at most 60 characters.
fn shorten(text: &str) -> String {
    let line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(60)
        .collect();
    if text.chars().count() > 60 {
        format!("{line}...")
    } else {
        line
    }
}

fn print_problems(problems: &[Problem]) {
    for problem in problems.iter().take(MAX_PROBLEMS) {
        println!("{}: {}", problem.file, problem.reason);
    }
    if problems.len() > MAX_PROBLEMS {
        println!(
            "{} more like these. --json lists them all.",
            problems.len() - MAX_PROBLEMS
        );
    }
}

fn print_json(report: &serde_json::Value) -> Result<(), String> {
    let text = serde_json::to_string_pretty(report).map_err(|e| e.to_string())?;
    println!("{text}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_become_snake_case_ids() {
        for (name, id) in [
            ("HealthPotion", "health_potion"),
            ("HEALTH_POTION", "health_potion"),
            ("Health Potion", "health_potion"),
            ("health-potion", "health_potion"),
            ("XPOrb", "xp_orb"),
            ("Sword2Hand", "sword2_hand"),
            ("_Key__Old_", "key_old"),
        ] {
            assert_eq!(snake_case(name), id, "{name}");
        }
        assert_eq!(
            Kind::Item.id("OBJECT_HEALTH_POTION", "OBJECT_").as_deref(),
            Some("fable:health_potion")
        );
        assert_eq!(Kind::Item.id("???", ""), None);
        assert_eq!(Kind::Quest.id("Q_Wasp", "Q_").as_deref(), Some("Q_Wasp"));
    }

    #[test]
    fn a_rule_fits_the_end_of_a_path_or_a_pattern() {
        let fits = |file: &str, path: &str| {
            let rule = format!(r#"{{"kind":"item","file":{file:?}}}"#);
            serde_json::from_str::<Rule>(&rule).unwrap().fits(path)
        };
        assert!(fits("Items.bxml", "media/data/items.bxml"));
        assert!(fits("Data\\Items.bxml", "media/data/items.bxml"));
        assert!(fits("items.bxml", "items.bxml"));
        assert!(!fits("Items.bxml", "media/data/olditems.bxml"));
        assert!(fits("items/*.bxml", "media/items/a/sword.bxml"));
        assert!(fits("*.slt", "media/game.slt"));
        assert!(!fits("items/*.bxml", "media/items/sword.str"));
        assert!(!fits("ab*ba.str", "aba.str"));
    }

    #[test]
    fn the_built_in_rules_are_valid() {
        for rule in parse_rules(BUILT_IN_RULES).unwrap() {
            rule.place().unwrap();
        }
    }
}
