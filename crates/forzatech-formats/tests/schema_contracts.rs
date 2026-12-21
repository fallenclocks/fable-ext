//! Comprehensive Draft 2020-12 JSON Schema contract tests for:
//! - `schemas/manifest.schema.json` (26 matrix fixtures + homepage authority/XSS regression tests)
//! - `schemas/patch.schema.json` (35 fixtures)
//! - `schemas/load_order.schema.json` (22 matrix fixtures + staging_dir & Gregorian RFC 3339 tests)
//!
//! Verifies meta-schema validity, linear-time `PatternOptions::regex()` compilation,
//! and identical behavior across `should_validate_formats(true)` and `should_validate_formats(false)`.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

use jsonschema::{Draft, PatternOptions, Validator};
use serde_json::{json, Value};

fn schemas_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas")
}

fn load_schema(file_name: &str) -> Value {
    let path = schemas_dir().join(file_name);
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("failed to read schema {}: {err}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|err| panic!("failed to parse JSON schema {}: {err}", path.display()))
}

struct CompiledSchema {
    strict_formats: Validator,
    regex_only: Validator,
}

fn compile_contract(file_name: &str) -> CompiledSchema {
    let schema = load_schema(file_name);

    // 1. Validate the schema itself against Draft 2020-12 meta-schema.
    jsonschema::draft202012::meta::validate(&schema).unwrap_or_else(|err| {
        panic!("{file_name} failed Draft 2020-12 meta-schema validation: {err}")
    });
    assert!(
        jsonschema::draft202012::meta::is_valid(&schema),
        "{file_name} must pass draft202012::meta::is_valid"
    );

    // 2. Prove every pattern in the schema compiles under Rust's linear-time `regex` engine (ReDoS-free).
    let linear_validator = jsonschema::options()
        .with_draft(Draft::Draft202012)
        .should_validate_formats(true)
        .with_pattern_options(PatternOptions::regex())
        .build(&schema)
        .unwrap_or_else(|err| {
            panic!("{file_name} must compile under linear-time PatternOptions::regex(): {err}")
        });

    // 3. Also build a format-ignoring validator to prove ECMA-262 patterns reject bad syntax independently.
    let regex_only = jsonschema::options()
        .with_draft(Draft::Draft202012)
        .should_validate_formats(false)
        .with_pattern_options(PatternOptions::regex())
        .build(&schema)
        .unwrap_or_else(|err| panic!("{file_name} failed format-ignoring build: {err}"));

    CompiledSchema {
        strict_formats: linear_validator,
        regex_only,
    }
}

fn assert_matrix(schema_name: &str, compiled: &CompiledSchema, cases: &[(&str, bool, Value)]) {
    for (id, expect_valid, payload) in cases {
        let strict_ok = compiled.strict_formats.is_valid(payload);
        let regex_only_ok = compiled.regex_only.is_valid(payload);

        if *expect_valid {
            if !strict_ok {
                let errs: Vec<String> = compiled
                    .strict_formats
                    .iter_errors(payload)
                    .map(|e| e.to_string())
                    .collect();
                panic!("{schema_name} case {id} expected VALID (strict_formats), got errors: {errs:#?}");
            }
            if !regex_only_ok {
                let errs: Vec<String> = compiled
                    .regex_only
                    .iter_errors(payload)
                    .map(|e| e.to_string())
                    .collect();
                panic!(
                    "{schema_name} case {id} expected VALID (regex_only), got errors: {errs:#?}"
                );
            }
        } else {
            assert!(
                !strict_ok,
                "{schema_name} case {id} expected INVALID (strict_formats) but passed: {payload}"
            );
            assert!(
                !regex_only_ok,
                "{schema_name} case {id} expected INVALID (regex_only) but passed: {payload}"
            );
        }
    }
}

#[test]
fn manifest_schema_full_matrix() {
    let compiled = compile_contract("manifest.schema.json");
    let max_mod_id = format!("a{}", "b".repeat(63));
    let too_long_mod_id = format!("a{}", "b".repeat(64));

    let cases: Vec<(&str, bool, Value)> = vec![
        // 8 Valid cases (M-V01 .. M-V08)
        (
            "M-V01",
            true,
            json!({
                "schema_version": 1,
                "mod_id": "ab",
                "name": "AB",
                "version": "0.1.0",
                "abi_version": "0.3"
            }),
        ),
        (
            "M-V02",
            true,
            json!({
                "schema_version": 1,
                "mod_id": "albion_combat_overhaul",
                "name": "Albion Combat Overhaul",
                "version": "1.2.3-beta.1+build.42",
                "abi_version": "0.1.0",
                "author": "FallenClocks",
                "description": "Rebalances melee weapons and stamina recovery.",
                "license": "MIT OR Apache-2.0",
                "homepage": "https://github.com/fallenclocks/fable-ext",
                "nexus_mod_id": 1024,
                "game_build_range": ">=1.0.0, <2.0.0",
                "dependencies": {
                    "core_lib": "^1.0",
                    "ui_kit": ">=0.1.0, <0.2.0"
                },
                "optional_dependencies": {
                    "photo_mode": "*"
                },
                "load_after": ["core_lib", "ui_kit"],
                "required_domains": {
                    "character": "^0.1",
                    "ui": "^0.1",
                    "economy": "^0.1",
                    "npc_social": "^0.1",
                    "combat": "^0.1",
                    "world": "^0.1"
                },
                "exclusive_paths": [
                    "Media/Data/Weapons.bxml",
                    "Media/Textures/Sword_D.swatchbin"
                ],
                "tiers": {
                    "assets": true,
                    "patches": ["patches/weapons.patch.json"],
                    "scripts": ["scripts/main.lua"],
                    "plugins": ["plugins/albion_combat.dll"]
                },
                "lua_limits": {
                    "max_memory_bytes": 16777216,
                    "max_instructions_per_call": 1000000
                },
                "keybinds": [
                    {
                        "id": "combat.toggle_hud",
                        "label": "Toggle Combat HUD",
                        "default_key": "F8",
                        "modifiers": ["ctrl", "shift"],
                        "allow_gamepad_chord": true
                    }
                ]
            }),
        ),
        (
            "M-V03",
            true,
            json!({
                "schema_version": 1,
                "mod_id": max_mod_id,
                "name": "Boundary 64",
                "version": "1.0.0",
                "abi_version": "0.3"
            }),
        ),
        (
            "M-V04",
            true,
            json!({
                "schema_version": 1,
                "mod_id": "future_abi_mod",
                "name": "Future ABI",
                "version": "1.0.0",
                "abi_version": "2.0"
            }),
        ),
        (
            "M-V05",
            true,
            json!({
                "schema_version": 1,
                "mod_id": "empty_optionals",
                "name": "Empty Optionals",
                "version": "0.1.0",
                "abi_version": "0.3",
                "description": "",
                "dependencies": {},
                "optional_dependencies": {},
                "load_after": [],
                "required_domains": {},
                "exclusive_paths": [],
                "tiers": {},
                "keybinds": []
            }),
        ),
        (
            "M-V06",
            true,
            json!({
                "schema_version": 1,
                "mod_id": "min_lua_limits",
                "name": "Min Limits",
                "version": "0.1.0",
                "abi_version": "0.3",
                "lua_limits": {
                    "max_memory_bytes": 65536,
                    "max_instructions_per_call": 1000
                }
            }),
        ),
        (
            "M-V07",
            true,
            json!({
                "schema_version": 1,
                "mod_id": "minimal_keybind",
                "name": "Minimal Keybind",
                "version": "0.1.0",
                "abi_version": "0.3",
                "keybinds": [
                    {
                        "id": "ui.open",
                        "label": "Open",
                        "default_key": "Insert"
                    }
                ]
            }),
        ),
        (
            "M-V08",
            true,
            json!({
                "schema_version": 1,
                "mod_id": "00_load_first",
                "name": "Load First",
                "version": "0.0.1",
                "abi_version": "0.3"
            }),
        ),
        // 18 Invalid cases (M-I01 .. M-I18)
        (
            "M-I01",
            false,
            json!({
                "schema_version": 2,
                "mod_id": "ab",
                "name": "AB",
                "version": "0.1.0",
                "abi_version": "0.3"
            }),
        ),
        (
            "M-I02",
            false,
            json!({
                "schema_version": 1,
                "mod_id": "a",
                "name": "Short",
                "version": "0.1.0",
                "abi_version": "0.3"
            }),
        ),
        (
            "M-I03",
            false,
            json!({
                "schema_version": 1,
                "mod_id": too_long_mod_id,
                "name": "Too Long",
                "version": "0.1.0",
                "abi_version": "0.3"
            }),
        ),
        (
            "M-I04",
            false,
            json!({
                "schema_version": 1,
                "mod_id": "MyMod",
                "name": "Uppercase",
                "version": "0.1.0",
                "abi_version": "0.3"
            }),
        ),
        (
            "M-I05",
            false,
            json!({
                "schema_version": 1,
                "mod_id": "../escape",
                "name": "Traversal",
                "version": "0.1.0",
                "abi_version": "0.3"
            }),
        ),
        (
            "M-I06",
            false,
            json!({
                "schema_version": 1,
                "mod_id": "_bin",
                "name": "Reserved Prefix",
                "version": "0.1.0",
                "abi_version": "0.3"
            }),
        ),
        (
            "M-I07",
            false,
            json!({
                "schema_version": 1,
                "mod_id": "mod with spaces",
                "name": "Spaces",
                "version": "0.1.0",
                "abi_version": "0.3"
            }),
        ),
        (
            "M-I08",
            false,
            json!({
                "schema_version": 1,
                "mod_id": "bad_semver",
                "name": "Bad SemVer",
                "version": "1.0",
                "abi_version": "0.3"
            }),
        ),
        (
            "M-I09",
            false,
            json!({
                "schema_version": 1,
                "mod_id": "bad_abi",
                "name": "Bad ABI",
                "version": "1.0.0",
                "abi_version": "v1.0"
            }),
        ),
        (
            "M-I10",
            false,
            json!({
                "schema_version": 1,
                "mod_id": "extra_prop",
                "name": "Extra",
                "version": "1.0.0",
                "abi_version": "0.3",
                "typo": true
            }),
        ),
        (
            "M-I11",
            false,
            json!({
                "schema_version": 1,
                "mod_id": "bad_domain",
                "name": "Bad Domain",
                "version": "1.0.0",
                "abi_version": "0.3",
                "required_domains": { "magic": "^0.1" }
            }),
        ),
        (
            "M-I12",
            false,
            json!({
                "schema_version": 1,
                "mod_id": "bad_dep_key",
                "name": "Bad Dep",
                "version": "1.0.0",
                "abi_version": "0.3",
                "dependencies": { "BadMod": "^1.0" }
            }),
        ),
        (
            "M-I13",
            false,
            json!({
                "schema_version": 1,
                "mod_id": "bad_vpath",
                "name": "Bad VPath",
                "version": "1.0.0",
                "abi_version": "0.3",
                "exclusive_paths": ["Media/../Secret.bxml"]
            }),
        ),
        (
            "M-I14",
            false,
            json!({
                "schema_version": 1,
                "mod_id": "low_mem",
                "name": "Low Mem",
                "version": "1.0.0",
                "abi_version": "0.3",
                "lua_limits": { "max_memory_bytes": 1024 }
            }),
        ),
        (
            "M-I15",
            false,
            json!({
                "schema_version": 1,
                "mod_id": "bad_uri",
                "name": "Bad URI",
                "version": "1.0.0",
                "abi_version": "0.3",
                "homepage": "not-a-uri"
            }),
        ),
        (
            "M-I16",
            false,
            json!({
                "schema_version": 1,
                "mod_id": "bad_modifier",
                "name": "Bad Modifier",
                "version": "1.0.0",
                "abi_version": "0.3",
                "keybinds": [
                    {
                        "id": "ui.open",
                        "label": "Open",
                        "default_key": "F8",
                        "modifiers": ["meta"]
                    }
                ]
            }),
        ),
        (
            "M-I17",
            false,
            json!({
                "schema_version": 1,
                "mod_id": "dup_load_after",
                "name": "Dup Load After",
                "version": "1.0.0",
                "abi_version": "0.3",
                "load_after": ["core_a", "core_a"]
            }),
        ),
        (
            "M-I18",
            false,
            json!({
                "schema_version": 1,
                "mod_id": "zero_nexus",
                "name": "Zero Nexus",
                "version": "1.0.0",
                "abi_version": "0.3",
                "nexus_mod_id": 0
            }),
        ),
        (
            "M-V-IDS",
            true,
            json!({
                "schema_version": 1,
                "mod_id": "cheat_menu",
                "name": "Cheat Menu",
                "version": "1.0.0",
                "abi_version": "0.3",
                "requires_ids": ["player.apply_damage", "world.spawn_item", "ui.hud_2d.draw"]
            }),
        ),
        (
            "M-I-IDS-CASE",
            false,
            json!({
                "schema_version": 1,
                "mod_id": "bad_ids",
                "name": "Bad IDs",
                "version": "1.0.0",
                "abi_version": "0.3",
                "requires_ids": ["Player.ApplyDamage"]
            }),
        ),
        (
            "M-I-IDS-FLAT",
            false,
            json!({
                "schema_version": 1,
                "mod_id": "bad_ids",
                "name": "Bad IDs",
                "version": "1.0.0",
                "abi_version": "0.3",
                "requires_ids": ["apply_damage"]
            }),
        ),
        (
            "M-I-IDS-DUP",
            false,
            json!({
                "schema_version": 1,
                "mod_id": "bad_ids",
                "name": "Bad IDs",
                "version": "1.0.0",
                "abi_version": "0.3",
                "requires_ids": ["player.apply_damage", "player.apply_damage"]
            }),
        ),
    ];

    assert_eq!(cases.len(), 30);
    assert_matrix("manifest.schema.json", &compiled, &cases);
}

#[test]
fn patch_schema_full_matrix() {
    let compiled = compile_contract("patch.schema.json");

    let cases: Vec<(&str, bool, Value)> = vec![
        // 10 Valid cases (P-V01 .. P-V10)
        (
            "P-V01",
            true,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [
                    {
                        "op": "set",
                        "path": "Items/Weapon[@id='sword_iron']/@base_damage",
                        "value": 45,
                        "value_type": "i32",
                        "comment": "Buff iron sword base damage"
                    }
                ]
            }),
        ),
        (
            "P-V02",
            true,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "description": "Complex guard and vec3 addition",
                "operations": [
                    {
                        "op": "add",
                        "path": "Items/Weapon[@id=\"sword_iron\" and @tier='2']/Stats/@offset",
                        "value": [1.0, -2.5, 0.0],
                        "value_type": "vec3",
                        "when": {
                            "all": [
                                { "mod_loaded": "core_lib" },
                                { "mod_not_loaded": ["legacy_mod", "old_patch"] },
                                { "build_gte": "1.2.3.4" },
                                {
                                    "any": [
                                        {
                                            "attr_equals": {
                                                "path": "Items/Weapon[@id='sword_iron']/@rarity",
                                                "value": "rare"
                                            }
                                        },
                                        { "not": { "mod_loaded": "hardcore_mode" } }
                                    ]
                                }
                            ]
                        }
                    }
                ]
            }),
        ),
        (
            "P-V03",
            true,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [
                    {
                        "op": "multiply",
                        "path": "Items/Weapon[@tier='1']/@base_damage",
                        "value": 1.25,
                        "allow_multi_match": true,
                        "expect_matches": 0
                    }
                ]
            }),
        ),
        (
            "P-V04",
            true,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [
                    { "op": "clamp", "path": "Root/@ver", "min": 1 }
                ]
            }),
        ),
        (
            "P-V05",
            true,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [
                    { "op": "clamp", "path": "Root/@ver", "max": 999.5 }
                ]
            }),
        ),
        (
            "P-V06",
            true,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [
                    { "op": "clamp", "path": "Root/@ver", "min": 10, "max": 250 }
                ]
            }),
        ),
        (
            "P-V07",
            true,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [
                    {
                        "op": "append",
                        "path": "Root",
                        "value": {
                            "tag": "Weapon",
                            "attrs": {
                                "id": "sword_silver",
                                "base_damage": 60,
                                "two_handed": false,
                                "pivot": [0.0, 1.5, -0.25]
                            },
                            "children": [
                                { "tag": "Modifier", "attrs": { "kind": "undead_bonus" } }
                            ]
                        }
                    }
                ]
            }),
        ),
        (
            "P-V08",
            true,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [
                    {
                        "op": "prepend",
                        "path": "A/B[@k='v']/C[@x=\"1\" and @y=\"2\"]",
                        "value": { "tag": "First" }
                    },
                    {
                        "op": "insert_before",
                        "path": "A/B[@k='v']/C[@x='1']",
                        "value": { "tag": "Before" }
                    },
                    {
                        "op": "insert_after",
                        "path": "A/B[@k='v']/C[@x='1']",
                        "value": { "tag": "After" }
                    },
                    {
                        "op": "upsert",
                        "path": "A/B[@k='v']",
                        "value": { "tag": "Upserted", "attrs": { "id": "u1" } }
                    }
                ]
            }),
        ),
        (
            "P-V09",
            true,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "exclusive": true,
                "operations": [
                    {
                        "op": "merge_attrs",
                        "path": "Items/Weapon[@id='sword_iron']",
                        "exclusive": true,
                        "value": { "tier": 3, "glow": [0.1, 0.2, 0.3] }
                    }
                ]
            }),
        ),
        (
            "P-V10",
            true,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [
                    {
                        "op": "remove",
                        "path": "Items/Weapon[@id='deprecated']",
                        "on_missing": "skip"
                    }
                ]
            }),
        ),
        // 25 Invalid cases (P-I01 .. P-I25)
        (
            "P-I01",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "remove", "path": "Items/Weapon[0]" }]
            }),
        ),
        (
            "P-I02",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "set", "path": "Items/Weapon[3]/@base_damage", "value": 10 }]
            }),
        ),
        (
            "P-I03",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "remove", "path": "Items/Weapon[last()]" }]
            }),
        ),
        (
            "P-I04",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "remove", "path": "Items/Weapon[position()=1]" }]
            }),
        ),
        (
            "P-I05",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "remove", "path": "Items/Weapon[]" }]
            }),
        ),
        (
            "P-I06",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "remove", "path": "Items/Weapon[@id='a'][0]" }]
            }),
        ),
        (
            "P-I07",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "remove", "path": "Items/Weapon[@id='a' and 0]" }]
            }),
        ),
        (
            "P-I08",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "remove", "path": "/Items/Weapon" }]
            }),
        ),
        (
            "P-I09",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "remove", "path": "Items/Weapon/" }]
            }),
        ),
        (
            "P-I10",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "remove", "path": "Items//Weapon" }]
            }),
        ),
        (
            "P-I11",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "set", "path": "@base_damage", "value": 10 }]
            }),
        ),
        (
            "P-I12",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "remove", "path": "Items/Weapon[@id=unquoted]" }]
            }),
        ),
        (
            "P-I13",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": []
            }),
        ),
        (
            "P-I14",
            false,
            json!({
                "schema_version": 1,
                "target": "../Windows/System32.bxml",
                "operations": [{ "op": "remove", "path": "Root" }]
            }),
        ),
        (
            "P-I15",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "set", "path": "Root/@x" }]
            }),
        ),
        (
            "P-I16",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "add", "path": "Root/@x", "value": "ten" }]
            }),
        ),
        (
            "P-I17",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "add", "path": "Root/@x", "value": [1.0, 2.0] }]
            }),
        ),
        (
            "P-I18",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "clamp", "path": "Root/@x" }]
            }),
        ),
        (
            "P-I19",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "clamp", "path": "Root/@x", "min": 0, "value": 5 }]
            }),
        ),
        (
            "P-I20",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "remove", "path": "Root/Node[@id='a']", "value": 1 }]
            }),
        ),
        (
            "P-I21",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "append", "path": "Root", "value": { "attrs": { "id": "a" } } }]
            }),
        ),
        (
            "P-I22",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "merge_attrs", "path": "Root", "value": {} }]
            }),
        ),
        (
            "P-I23",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "set", "path": "Root/@x", "value": 5, "min": 0 }]
            }),
        ),
        (
            "P-I24",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [{ "op": "remove", "path": "Root/A", "when": {} }]
            }),
        ),
        (
            "P-I25",
            false,
            json!({
                "schema_version": 1,
                "target": "Media/Data/Items.bxml",
                "operations": [
                    {
                        "op": "remove",
                        "path": "Root/A",
                        "when": {
                            "attr_equals": {
                                "path": "Items/Weapon[0]/@id",
                                "value": "sword"
                            }
                        }
                    }
                ]
            }),
        ),
    ];

    assert_eq!(cases.len(), 35);
    assert_matrix("patch.schema.json", &compiled, &cases);
}

#[test]
fn load_order_schema_full_matrix() {
    let compiled = compile_contract("load_order.schema.json");

    let cases: Vec<(&str, bool, Value)> = vec![
        // 6 Valid cases (L-V01 .. L-V06)
        (
            "L-V01",
            true,
            json!({
                "schema_version": 1,
                "generated_by": "standalone",
                "generated_at": "2026-12-09T20:30:00Z",
                "mods": []
            }),
        ),
        (
            "L-V02",
            true,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09T20:30:00+00:00",
                "profile": "Albion Playthrough",
                "game_root": "C:\\Program Files (x86)\\Steam\\steamapps\\common\\Fable",
                "mods": [
                    {
                        "mod_id": "core_lib",
                        "enabled": true,
                        "priority": 0,
                        "staging_dir": "core_lib",
                        "real_path": "C:\\MO2\\mods\\Core Lib\\FableExtMods\\core_lib",
                        "source_mod_name": "Core Lib"
                    },
                    {
                        "mod_id": "sword_rebalance",
                        "enabled": false,
                        "priority": 1
                    }
                ]
            }),
        ),
        (
            "L-V03",
            true,
            json!({
                "schema_version": 1,
                "generated_by": "cli",
                "generated_at": "2026-12-09T12:30:00-08:00",
                "mods": [{ "mod_id": "ab", "enabled": true, "priority": 0 }]
            }),
        ),
        (
            "L-V04",
            true,
            json!({
                "schema_version": 1,
                "generated_by": "cli",
                "generated_at": "2026-12-09t20:30:00z",
                "mods": []
            }),
        ),
        (
            "L-V05",
            true,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09T20:30:00.123456789Z",
                "mods": []
            }),
        ),
        (
            "L-V06",
            true,
            json!({
                "schema_version": 1,
                "generated_by": "cli",
                "generated_at": "2026-12-09T20:30:00Z",
                "game_root": "/mnt/games/Fable",
                "mods": [
                    {
                        "mod_id": "mod_a",
                        "enabled": true,
                        "priority": 0,
                        "real_path": "/mnt/mods/mod_a"
                    }
                ]
            }),
        ),
        // 16 Invalid cases (L-I01 .. L-I16)
        (
            "L-I01",
            false,
            json!({
                "schema_version": 2,
                "generated_by": "standalone",
                "generated_at": "2026-12-09T20:30:00Z",
                "mods": []
            }),
        ),
        (
            "L-V-vortex",
            true,
            json!({
                "schema_version": 1,
                "generated_by": "vortex",
                "generated_at": "2026-12-09T20:30:00Z",
                "mods": []
            }),
        ),
        (
            "L-I02",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "unknown_manager",
                "generated_at": "2026-12-09T20:30:00Z",
                "mods": []
            }),
        ),
        (
            "L-I03",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09T20:30:00",
                "mods": []
            }),
        ),
        (
            "L-I04",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09",
                "mods": []
            }),
        ),
        (
            "L-I05",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-13-09T20:30:00Z",
                "mods": []
            }),
        ),
        (
            "L-I06",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09T20:30:00.Z",
                "mods": []
            }),
        ),
        (
            "L-I07",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09T20:30:60Z",
                "mods": []
            }),
        ),
        (
            "L-I08",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09T20:30:00Z",
                "mods": [{ "mod_id": "ab", "enabled": true, "priority": -1 }]
            }),
        ),
        (
            "L-I09",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09T20:30:00Z",
                "mods": [{ "mod_id": "ab", "enabled": true, "priority": 1.5 }]
            }),
        ),
        (
            "L-I10",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09T20:30:00Z",
                "mods": [{ "mod_id": "../bad", "enabled": true, "priority": 0 }]
            }),
        ),
        (
            "L-I11",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09T20:30:00Z",
                "mods": [{ "mod_id": "ab", "priority": 0 }]
            }),
        ),
        (
            "L-I12",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09T20:30:00Z",
                "mods": [{ "mod_id": "ab", "enabled": true, "priority": 0, "extra": 1 }]
            }),
        ),
        (
            "L-I13",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09T20:30:00Z",
                "extra": 1,
                "mods": []
            }),
        ),
        (
            "L-I14",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09T20:30:00Z",
                "profile": "",
                "mods": []
            }),
        ),
        (
            "L-I15",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09T20:30:00Z",
                "mods": [
                    {
                        "mod_id": "ab",
                        "enabled": true,
                        "priority": 0,
                        "real_path": "C:\\bad\u{0000}path"
                    }
                ]
            }),
        ),
        (
            "L-I16",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09T20:30:00Z",
                "mods": [
                    { "mod_id": "ab", "enabled": true, "priority": 0 },
                    { "mod_id": "ab", "enabled": true, "priority": 0 }
                ]
            }),
        ),
    ];

    assert_eq!(cases.len(), 23);
    assert_matrix("load_order.schema.json", &compiled, &cases);

    // Exact Gregorian calendar + leap-year RFC 3339 dates enforced in BOTH strict_formats and regex_only (C1-D2).
    let calendar_cases: Vec<(&str, bool, Value)> = vec![
        (
            "L-CAL-I01-feb30",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-02-30T00:00:00Z",
                "mods": []
            }),
        ),
        (
            "L-CAL-I02-nonleap-2026-feb29",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-02-29T00:00:00Z",
                "mods": []
            }),
        ),
        (
            "L-CAL-I03-apr31",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-04-31T00:00:00Z",
                "mods": []
            }),
        ),
        (
            "L-CAL-I04-century-nonleap-1900-feb29",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "1900-02-29T00:00:00Z",
                "mods": []
            }),
        ),
        (
            "L-CAL-I05-century-nonleap-2100-feb29",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2100-02-29T00:00:00Z",
                "mods": []
            }),
        ),
        (
            "L-CAL-V01-leap-2024-feb29",
            true,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2024-02-29T00:00:00Z",
                "mods": []
            }),
        ),
        (
            "L-CAL-V02-century-leap-2000-feb29",
            true,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2000-02-29T00:00:00Z",
                "mods": []
            }),
        ),
        (
            "L-CAL-V03-feb28",
            true,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-02-28T23:59:59Z",
                "mods": []
            }),
        ),
    ];
    assert_matrix(
        "load_order.schema.json (C1-D2 calendar)",
        &compiled,
        &calendar_cases,
    );
}

#[test]
fn regression_c1_d1_load_order_staging_dir_forbids_traversal_and_absolute_paths() {
    let compiled = compile_contract("load_order.schema.json");
    let cases: Vec<(&str, bool, Value)> = vec![
        (
            "L-SD-V01-simple",
            true,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09T20:30:00Z",
                "mods": [{ "mod_id": "core_lib", "enabled": true, "priority": 0, "staging_dir": "core_lib" }]
            }),
        ),
        (
            "L-SD-V02-nested-relative",
            true,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09T20:30:00Z",
                "mods": [{ "mod_id": "core_lib", "enabled": true, "priority": 0, "staging_dir": "sub/core_lib" }]
            }),
        ),
        (
            "L-SD-I01-dotdot-traversal",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09T20:30:00Z",
                "mods": [{ "mod_id": "core_lib", "enabled": true, "priority": 0, "staging_dir": "../../Windows/System32" }]
            }),
        ),
        (
            "L-SD-I02-windows-absolute",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09T20:30:00Z",
                "mods": [{ "mod_id": "core_lib", "enabled": true, "priority": 0, "staging_dir": "C:\\Windows\\System32" }]
            }),
        ),
        (
            "L-SD-I03-unix-absolute",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09T20:30:00Z",
                "mods": [{ "mod_id": "core_lib", "enabled": true, "priority": 0, "staging_dir": "/etc/passwd" }]
            }),
        ),
        (
            "L-SD-I04-interior-dotdot",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09T20:30:00Z",
                "mods": [{ "mod_id": "core_lib", "enabled": true, "priority": 0, "staging_dir": "sub/../escape" }]
            }),
        ),
        (
            "L-SD-I05-backslash",
            false,
            json!({
                "schema_version": 1,
                "generated_by": "mo2",
                "generated_at": "2026-12-09T20:30:00Z",
                "mods": [{ "mod_id": "core_lib", "enabled": true, "priority": 0, "staging_dir": "sub\\core_lib" }]
            }),
        ),
    ];
    assert_matrix(
        "load_order.schema.json (C1-D1 staging_dir)",
        &compiled,
        &cases,
    );
}

#[test]
fn regression_c1_d3_manifest_homepage_rejects_empty_host_and_xss_urls() {
    let compiled = compile_contract("manifest.schema.json");
    let make_manifest = |url: &str| {
        json!({
            "schema_version": 1,
            "mod_id": "test_mod",
            "name": "Test Mod",
            "version": "1.0.0",
            "abi_version": "0.3",
            "homepage": url
        })
    };

    let cases: Vec<(&str, bool, Value)> = vec![
        // Valid HTTP/HTTPS URLs
        (
            "M-HP-V01-github",
            true,
            make_manifest("https://github.com/fallenclocks/fable-ext"),
        ),
        (
            "M-HP-V02-nexus-query-fragment",
            true,
            make_manifest("https://www.nexusmods.com/fable/mods/42?tab=files#anchor"),
        ),
        (
            "M-HP-V03-ipv6-port",
            true,
            make_manifest("http://[::1]:8080/docs"),
        ),
        (
            "M-HP-V04-punycode",
            true,
            make_manifest("https://xn--bcher-kva.example/"),
        ),
        // Invalid / empty-host / XSS / malformed URLs (rejected in BOTH modes)
        (
            "M-HP-I01-empty-host-slash",
            false,
            make_manifest("https:///"),
        ),
        (
            "M-HP-I02-empty-host-port",
            false,
            make_manifest("https://:80"),
        ),
        (
            "M-HP-I03-xss-script",
            false,
            make_manifest("https://a<script>alert(1)</script>"),
        ),
        (
            "M-HP-I04-unclosed-ipv6",
            false,
            make_manifest("https://[invalid"),
        ),
        (
            "M-HP-I05-nonnumeric-port",
            false,
            make_manifest("https://example.com:notaport"),
        ),
        (
            "M-HP-I06-backslash",
            false,
            make_manifest("https://example.com\\evil"),
        ),
        (
            "M-HP-I07-double-quote",
            false,
            make_manifest("https://foo\"bar"),
        ),
    ];
    assert_matrix("manifest.schema.json (C1-D3 homepage)", &compiled, &cases);
}

#[test]
fn adversarial_redos_inputs_reject_quickly() {
    let patch = compile_contract("patch.schema.json");
    let huge_bad_path = format!("{}[0]", "A/".repeat(500));
    let payload = json!({
        "schema_version": 1,
        "target": "Media/Data/Items.bxml",
        "operations": [{ "op": "remove", "path": huge_bad_path }]
    });
    assert!(!patch.strict_formats.is_valid(&payload));

    let many_preds = format!("Root[@a='1'{} and 0]", " and @b='2'".repeat(150));
    let payload2 = json!({
        "schema_version": 1,
        "target": "Media/Data/Items.bxml",
        "operations": [{ "op": "remove", "path": many_preds }]
    });
    assert!(!patch.strict_formats.is_valid(&payload2));
}

#[test]
fn config_ui_schema_contract() {
    let c = compile_contract("config_ui.schema.json");
    let setting = |extra: Value| {
        let mut base = json!({"key": "a.b", "label": "L"});
        base.as_object_mut()
            .expect("obj")
            .extend(extra.as_object().expect("obj").clone());
        base
    };
    let doc = |settings: Vec<Value>| {
        json!({"schema_version": 1, "pages": [
            {"id": "p", "label": "P", "sections": [{"id": "s", "label": "S", "settings": settings}]}
        ]})
    };
    let valid = doc(vec![
        setting(json!({"type": "bool", "requires_restart": true, "tooltip": "t"})),
        setting(json!({"type": "int", "min": 0, "max": 9, "step": 3})),
        setting(json!({"type": "float", "min": 0.5, "max": 2, "step": 0.25})),
        setting(json!({"type": "enum", "options": [{"value": "a", "label": "A"}]})),
        setting(
            json!({"type": "string", "max_length": 64, "visible_when": {"key": "a.b", "equals": true}}),
        ),
        setting(json!({"type": "keybind"})),
        setting(
            json!({"type": "color", "alpha": true, "visible_when": {"key": "a.b", "not_equals": false}}),
        ),
    ]);
    assert!(c.strict_formats.is_valid(&valid));
    assert!(c.regex_only.is_valid(&valid));

    let invalid = [
        doc(vec![setting(json!({"type": "slider"}))]),
        doc(vec![setting(json!({"type": "int", "min": 0}))]),
        doc(vec![setting(json!({"type": "int", "min": 0, "max": 1.5}))]),
        doc(vec![setting(
            json!({"type": "int", "min": 0, "max": 1, "step": 0}),
        )]),
        doc(vec![setting(
            json!({"type": "float", "min": 0, "max": 1, "step": 0}),
        )]),
        doc(vec![setting(json!({"type": "enum", "options": []}))]),
        doc(vec![setting(json!({"type": "bool", "min": 1}))]),
        doc(vec![setting(json!({"type": "string", "max_length": 5000}))]),
        doc(vec![setting(json!({"type": "bool", "key": "a..b"}))]),
        doc(vec![setting(json!({"type": "bool", "label": ""}))]),
        doc(vec![]),
        json!({"schema_version": 2, "pages": valid["pages"].clone()}),
        json!({"schema_version": 1, "pages": []}),
        json!({"schema_version": 1}),
        json!({"schema_version": 1, "pages": valid["pages"].clone(), "extra": 1}),
        json!({"schema_version": 1, "pages": [{"id": "P!", "label": "P", "sections": valid["pages"][0]["sections"].clone()}]}),
    ];
    for (i, bad) in invalid.iter().enumerate() {
        assert!(
            !c.strict_formats.is_valid(bad),
            "invalid fixture {i} accepted: {bad}"
        );
        assert!(
            !c.regex_only.is_valid(bad),
            "regex-only accepted fixture {i}"
        );
    }
}
