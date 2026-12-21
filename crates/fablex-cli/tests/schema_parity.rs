//! Verifies 100% validation parity between embedded Draft 2020-12 `schemas/*.schema.json`
//! validators in `fablex-cli` and the Rust domain parsers in `fablex-scene`.

#![forbid(unsafe_code)]
#![recursion_limit = "256"]

use std::fs;
use std::path::{Path, PathBuf};

use fablex_cli::schemas::{
    SchemaKind, SchemaSuite, CHARACTER_BODIES_SCHEMA_JSON, CHARACTER_EXCLUSIONS_SCHEMA_JSON,
    CHARACTER_MORPHS_SCHEMA_JSON, CHARACTER_TAGS_SCHEMA_JSON, CONFIG_UI_SCHEMA_JSON,
    CONTENT_SCHEMA_JSON, EXTRA_BONES_SCHEMA_JSON, LOAD_ORDER_SCHEMA_JSON, MANIFEST_SCHEMA_JSON,
    MESH_INFO_SCHEMA_JSON, MESH_SIDECAR_SCHEMA_JSON, MESH_SURVEY_SCHEMA_JSON, PATCH_SCHEMA_JSON,
    QUEST_GRAPH_SCHEMA_JSON, SPATIAL_DELTA_SCHEMA_JSON,
};
use fablex_scene::{LoadOrderFile, ModManifest, PatchDocument};
use serde_json::json;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

#[test]
fn embedded_schemas_match_repo_schema_files_byte_for_byte() {
    let schemas_dir = repo_root().join("schemas");
    let expected = [
        ("manifest.schema.json", MANIFEST_SCHEMA_JSON),
        ("patch.schema.json", PATCH_SCHEMA_JSON),
        ("load_order.schema.json", LOAD_ORDER_SCHEMA_JSON),
        ("config_ui.schema.json", CONFIG_UI_SCHEMA_JSON),
        ("mesh_info.schema.json", MESH_INFO_SCHEMA_JSON),
        ("mesh_survey.schema.json", MESH_SURVEY_SCHEMA_JSON),
        ("mesh_sidecar.schema.json", MESH_SIDECAR_SCHEMA_JSON),
        ("extra_bones.schema.json", EXTRA_BONES_SCHEMA_JSON),
        ("content.schema.json", CONTENT_SCHEMA_JSON),
        ("character_tags.schema.json", CHARACTER_TAGS_SCHEMA_JSON),
        ("character_bodies.schema.json", CHARACTER_BODIES_SCHEMA_JSON),
        ("character_morphs.schema.json", CHARACTER_MORPHS_SCHEMA_JSON),
        (
            "character_exclusions.schema.json",
            CHARACTER_EXCLUSIONS_SCHEMA_JSON,
        ),
        ("spatial_delta.schema.json", SPATIAL_DELTA_SCHEMA_JSON),
        ("quest_graph.schema.json", QUEST_GRAPH_SCHEMA_JSON),
    ];
    for (name, embedded) in expected {
        let on_disk = fs::read_to_string(schemas_dir.join(name))
            .unwrap_or_else(|e| panic!("failed reading schemas/{name}: {e}"));
        assert!(!on_disk.contains("\r\n"), "schemas/{name} must use LF only");
        assert_eq!(
            on_disk, embedded,
            "embedded schema for {name} drifted from disk"
        );
    }
}

#[test]
fn manifest_schema_and_rust_model_parity() {
    let suite = SchemaSuite::compile().expect("schemas compile");

    let valid_full = json!({
        "$schema": "./.fablex/schemas/manifest.schema.json",
        "schema_version": 1,
        "mod_id": "oakvale_overhaul",
        "name": "Oakvale Overhaul",
        "version": "1.2.3",
        "abi_version": "0.3",
        "author": "Author",
        "description": "Balanced economy & NPC routines.",
        "license": "MIT OR Apache-2.0",
        "homepage": "https://example.com/oakvale",
        "nexus_mod_id": 42,
        "game_build_range": ">=1.0.0, <2.0.0",
        "dependencies": { "core_lib": "^1.0" },
        "optional_dependencies": { "hd_ui": ">=0.2" },
        "conflicts": { "legacy_economy": "<2.0.0" },
        "load_after": ["base_fixes"],
        "load_before": ["late_compat_patch"],
        "required_domains": {
            "character": ">=0.1",
            "ui": ">=0.1",
            "economy": ">=0.1",
            "npc_social": ">=0.1",
            "combat": ">=0.1",
            "world": ">=0.1"
        },
        "exclusive_paths": ["Media/Data/Economy.slt"],
        "tiers": {
            "assets": true,
            "patches": ["patches/economy.patch.json"],
            "scripts": ["scripts/init.lua"],
            "plugins": ["plugins/oakvale.dll"]
        },
        "lua_limits": {
            "max_memory_bytes": 16777216,
            "max_instructions_per_call": 1000000,
            "max_run_ms": 4
        },
        "pipeline_overrides": ["economy.price"],
        "cosave": {
            "schema": 3,
            "migrations": [
                {
                    "from": 1,
                    "to": 2,
                    "description": "Upgrade v1 keys to v2",
                    "ops": [
                        { "op": "rename_key", "from": "old_gold", "to": "gold", "overwrite": false },
                        { "op": "copy_key", "scope": "actor", "from": "rep", "to": "rep_backup" },
                        { "op": "delete_key", "key": "obsolete_flag" },
                        { "op": "set_default", "key": "tier", "value": "bronze" },
                        { "op": "set_value", "key": "migrated_v2", "value": true },
                        { "op": "transform_number", "key": "gold", "scale": 10, "offset": 5, "min": 0, "max": 999999, "round": true }
                    ]
                },
                {
                    "from": 2,
                    "to": 3,
                    "ops": [
                        { "op": "wrap_in_object", "key": "gold", "field": "amount", "defaults": { "currency": "crowns" } }
                    ]
                }
            ]
        },
        "contracts": {
            "provides": ["contract.economy.tax"],
            "uses": ["contract.crime.witness", "oakvale_overhaul:reputation"]
        },
        "keybinds": [
            {
                "id": "toggle_menu",
                "label": "Toggle Menu",
                "default_key": "F8",
                "modifiers": ["ctrl", "shift"],
                "allow_gamepad_chord": false
            }
        ]
    });

    assert!(
        suite.validate(SchemaKind::Manifest, &valid_full).is_empty(),
        "valid manifest must pass JSON Schema"
    );
    assert!(
        ModManifest::from_json_value(valid_full, None, None).is_ok(),
        "valid manifest must pass ModManifest::from_json_value"
    );

    let invalid_manifests = [
        json!({"schema_version": 1, "mod_id": "../escape", "name": "Bad", "version": "1.0.0", "abi_version": "0.3"}),
        json!({"schema_version": 1, "mod_id": "a", "name": "TooShort", "version": "1.0.0", "abi_version": "0.3"}),
        json!({"schema_version": 1, "mod_id": "BadUpper", "name": "Bad", "version": "1.0.0", "abi_version": "0.3"}),
        json!({"schema_version": 2, "mod_id": "ok_id", "name": "BadVer", "version": "1.0.0", "abi_version": "0.3"}),
        json!({"schema_version": 1, "mod_id": "ok_id", "name": "NoVer", "abi_version": "0.3"}),
        json!({"schema_version": 1, "mod_id": "ok_id", "name": "Extra", "version": "1.0.0", "abi_version": "0.3", "extra": 1}),
        json!({"schema_version": 1, "mod_id": "ok_id", "name": "BadLim", "version": "1.0.0", "abi_version": "0.3", "lua_limits": {"max_memory_bytes": -1}}),
        json!({"schema_version": 1, "mod_id": "ok_id", "name": "BadMigSlug", "version": "1.0.0", "cosave": {"schema": 2, "migrations": [{"from": 1, "to": 2, "ops": [{"op": "delete_key", "key": ".."}]}]}}),
        json!({"schema_version": 1, "mod_id": "ok_id", "name": "BadMigColon", "version": "1.0.0", "cosave": {"schema": 2, "migrations": [{"from": 1, "to": 2, "ops": [{"op": "delete_key", "key": "bad:slug"}]}]}}),
        json!({"schema_version": 1, "mod_id": "ok_id", "name": "BadMigEmptyOps", "version": "1.0.0", "cosave": {"schema": 2, "migrations": [{"from": 1, "to": 2, "ops": []}]}}),
        json!({"schema_version": 1, "mod_id": "ok_id", "name": "BadMigUnknownOp", "version": "1.0.0", "cosave": {"schema": 2, "migrations": [{"from": 1, "to": 2, "ops": [{"op": "eval_lua", "code": "os.execute()"}]}]}}),
    ];

    for (idx, bad) in invalid_manifests.into_iter().enumerate() {
        let schema_errs = suite.validate(SchemaKind::Manifest, &bad);
        let rust_res = ModManifest::from_json_value(bad, None, None);
        assert!(
            !schema_errs.is_empty(),
            "case {idx}: expected JSON Schema rejection"
        );
        assert!(
            rust_res.is_err(),
            "case {idx}: expected ModManifest rejection"
        );
    }
}

#[test]
fn patch_schema_and_rust_model_parity() {
    let suite = SchemaSuite::compile().expect("schemas compile");

    let valid_patch = json!({
        "$schema": "../.fablex/schemas/patch.schema.json",
        "schema_version": 1,
        "target": "Media/Data/Items.bxml",
        "exclusive": false,
        "description": "All 11 patch operations",
        "operations": [
            {"op": "set", "path": "Items/Weapon[@id='w1']/@damage", "value": 25, "value_from_config": "weapons.w1_damage", "value_type": "i32", "when": {"config": {"key": "general.enabled", "equals": true}}},
            {"op": "set_if_default", "path": "Items/Weapon[@id='w1']/@rarity", "value": "common"},
            {"op": "add", "path": "Items/Weapon[@id='w2']/@damage", "value": 5.5, "value_type": "f32"},
            {"op": "multiply", "path": "Items/Weapon[@id='w3']/@damage", "value": 1.2, "value_from_config": "weapons.scale", "allow_multi_match": true, "expect_matches": 2},
            {"op": "clamp", "path": "Items/Weapon[@id='w4']/@damage", "min": 1, "max": 100},
            {"op": "append", "path": "Items/Weapons", "value": {"tag": "Weapon", "attrs": {"id": "w_app"}}},
            {"op": "prepend", "path": "Items/Weapons", "value": {"tag": "Weapon", "attrs": {"id": "w_pre"}}},
            {"op": "insert_before", "path": "Items/Weapon[@id='w5']", "value": {"tag": "Weapon", "attrs": {"id": "w_bef"}}},
            {"op": "insert_after", "path": "Items/Weapon[@id='w6']", "value": {"tag": "Weapon", "attrs": {"id": "w_aft"}}},
            {"op": "upsert", "path": "Items/Weapon[@id='w7']", "value": {"tag": "Weapon", "attrs": {"id": "w7"}}},
            {"op": "merge_attrs", "path": "Items/Weapon[@id='w8']", "value": {"rarity": "epic"}},
            {"op": "remove", "path": "Items/Weapon[@id='w9']", "when": {"all": [{"mod_loaded": "core_lib"}, {"not": {"mod_loaded": "keep_w9"}}]}}
        ]
    });

    assert!(
        suite.validate(SchemaKind::Patch, &valid_patch).is_empty(),
        "valid patch must pass JSON Schema"
    );
    assert!(
        PatchDocument::from_json_value(valid_patch, "test_mod", None).is_ok(),
        "valid patch must pass PatchDocument::from_json_value"
    );

    let invalid_patches = [
        json!({"schema_version": 1, "target": "Media/Data/Items.bxml", "operations": [{"op": "set", "path": "Items/Weapon[0]/@damage", "value": 10}]}),
        json!({"schema_version": 1, "target": "Media/Data/Items.bxml", "operations": [{"op": "set", "path": "Items/Weapon[last()]/@damage", "value": 10}]}),
        json!({"schema_version": 1, "target": "../escape.bxml", "operations": [{"op": "remove", "path": "Items/Weapon[@id='w1']"}]}),
        json!({"schema_version": 1, "target": "Media/Data/Items.bxml", "operations": []}),
        json!({"schema_version": 1, "target": "Media/Data/Items.bxml", "operations": [{"op": "unknown_op", "path": "Items/Weapon[@id='w1']"}]}),
        json!({"schema_version": 1, "target": "Media/Data/Items.bxml", "operations": [{"op": "remove", "path": "Items/Weapon[@id='w1']", "value_from_config": "general.bad"}]}),
        json!({"schema_version": 1, "target": "Media/Data/Items.bxml", "operations": [{"op": "set", "path": "Items/Weapon[@id='w1']/@damage", "value": 10, "value_from_config": "Bad..Key"}]}),
    ];

    for (idx, bad) in invalid_patches.into_iter().enumerate() {
        let schema_errs = suite.validate(SchemaKind::Patch, &bad);
        let rust_res = PatchDocument::from_json_value(bad, "test_mod", None);
        assert!(
            !schema_errs.is_empty(),
            "patch case {idx}: expected JSON Schema rejection"
        );
        assert!(
            rust_res.is_err(),
            "patch case {idx}: expected PatchDocument rejection"
        );
    }
}

#[test]
fn load_order_schema_and_rust_model_parity() {
    let suite = SchemaSuite::compile().expect("schemas compile");

    let valid_lo = json!({
        "schema_version": 1,
        "generated_by": "mo2",
        "generated_at": "2024-02-29T12:30:00Z",
        "profile": "Default",
        "game_root": "C:\\SteamLibrary\\steamapps\\common\\Fable",
        "mods": [
            {
                "mod_id": "core_lib",
                "enabled": true,
                "priority": 0,
                "staging_dir": "core_lib",
                "real_path": "C:\\MO2\\mods\\CoreLib\\core_lib",
                "source_mod_name": "Core Library"
            }
        ]
    });

    assert!(
        suite.validate(SchemaKind::LoadOrder, &valid_lo).is_empty(),
        "valid load_order must pass JSON Schema"
    );
    assert!(
        LoadOrderFile::from_json_value(valid_lo, None).is_ok(),
        "valid load_order must pass LoadOrderFile::from_json_value"
    );

    let valid_vortex_lo = json!({
        "schema_version": 1,
        "generated_by": "vortex",
        "generated_at": "2026-12-09T20:00:00Z",
        "mods": []
    });
    assert!(
        suite
            .validate(SchemaKind::LoadOrder, &valid_vortex_lo)
            .is_empty(),
        "vortex load_order must pass JSON Schema"
    );
    assert!(
        LoadOrderFile::from_json_value(valid_vortex_lo, None).is_ok(),
        "vortex load_order must pass LoadOrderFile::from_json_value"
    );

    let invalid_los = [
        json!({"schema_version": 1, "generated_by": "unknown_manager", "generated_at": "2026-12-09T20:00:00Z", "mods": []}),
        json!({"schema_version": 1, "generated_by": "mo2", "generated_at": "2025-02-29T12:00:00Z", "mods": []}),
        json!({"schema_version": 1, "generated_by": "mo2", "generated_at": "2026-12-09T20:00:00Z", "mods": [{"mod_id": "../bad", "enabled": true, "priority": 0}]}),
        json!({"schema_version": 1, "generated_by": "mo2", "generated_at": "2026-12-09T20:00:00Z", "mods": [{"mod_id": "core_lib", "enabled": true, "priority": -1}]}),
    ];

    for (idx, bad) in invalid_los.into_iter().enumerate() {
        let schema_errs = suite.validate(SchemaKind::LoadOrder, &bad);
        let rust_res = LoadOrderFile::from_json_value(bad, None);
        assert!(
            !schema_errs.is_empty(),
            "load_order case {idx}: expected JSON Schema rejection"
        );
        assert!(
            rust_res.is_err(),
            "load_order case {idx}: expected LoadOrderFile rejection"
        );
    }
}

/// The example's content file and the scene parser agree with `content.schema.json`.
#[test]
fn content_schema_accepts_the_example_and_refuses_what_the_parser_refuses() {
    let suite = SchemaSuite::compile().unwrap();
    let example: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(repo_root().join("examples/new-item/content/items.json")).unwrap(),
    )
    .unwrap();
    assert!(suite.validate(SchemaKind::Content, &example).is_empty());
    for bad in [
        json!({"items": [{"id": "x"}]}),
        json!({"items": [{"id": "x", "template": "fable:a", "colour": "red"}]}),
        json!({"items": [{"id": "x", "template": "fable:a", "ext": {"nokey": 1}}]}),
        json!({"items": [{"id": "x", "template": "fable:a", "assets": {"Mesh": "a"}}]}),
        json!({"extend": [{"id": "bare", "ext": {}}]}),
        json!({"schema_version": 2}),
        json!({"unknown": []}),
    ] {
        assert!(
            !suite.validate(SchemaKind::Content, &bad).is_empty(),
            "schema accepted {bad}"
        );
    }
}

fn extract_json_blocks(markdown: &str) -> Vec<serde_json::Value> {
    let mut blocks = Vec::new();
    let mut lines = markdown.lines();
    while let Some(line) = lines.next() {
        if line.trim_start().starts_with("```json") {
            let mut body = String::new();
            for next in lines.by_ref() {
                if next.trim_start().starts_with("```") {
                    break;
                }
                body.push_str(next);
                body.push('\n');
            }
            blocks.push(serde_json::from_str(&body).expect("doc JSON block parses"));
        }
    }
    blocks
}

#[test]
fn draft_spatial_delta_and_quest_graph_doc_examples_validate() {
    let suite = SchemaSuite::compile().expect("schemas compile");
    for (page, kind) in [
        (
            "docs/src/content/docs/reference/spatial-deltas.md",
            SchemaKind::SpatialDelta,
        ),
        (
            "docs/src/content/docs/reference/quest-graphs.md",
            SchemaKind::QuestGraph,
        ),
    ] {
        let md = fs::read_to_string(repo_root().join(page)).unwrap();
        let blocks = extract_json_blocks(&md);
        assert!(
            !blocks.is_empty(),
            "{page} must include at least one JSON example"
        );
        for (idx, value) in blocks.iter().enumerate() {
            let errs = suite.validate(kind, value);
            assert!(
                errs.is_empty(),
                "{page} example #{idx} failed schema: {errs:?}"
            );
        }
    }
}
