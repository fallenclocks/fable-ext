//! Comprehensive integration and unit test suite for `fablex-scene`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use fablex_abi::{FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR};
use fablex_bridge_api::{
    DomainId, EngineBridge, HookContext, HookControl, HookPoint, MockEngineBridge, OverrideSource,
    VPath,
};
use fablex_scene::{
    check_mods_dir, coerce_json_value, discover_mods_dir, AbiVersion, CallbackMultiplexer,
    CheckReport, ContentRating, DataDocument, DataNode, ErrorCode, KeyedPath, LoadOrderEntry,
    LoadOrderFile, LoadOrderGenerator, LoadOrderInput, LoadOrderSolver, ModCandidate, ModManifest,
    ModPatch, PatchDocument, PatchEngine, SceneCheckOptions, Severity, SolveOptions,
    TransactionLog, TypedValue, ValueType, VfsRegistry,
};
use serde_json::json;
use tempfile::TempDir;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn load_schema(name: &str) -> serde_json::Value {
    let p = repo_root().join("schemas").join(name);
    let raw = std::fs::read_to_string(&p).expect("read schema");
    serde_json::from_str(&raw).expect("parse schema")
}

fn minimal_manifest_value(mod_id: &str) -> serde_json::Value {
    json!({
        "schema_version": 1,
        "mod_id": mod_id,
        "name": format!("Test {mod_id}"),
        "version": "1.0.0",
        "author": "TestAuthor",
        "abi_version": format!("{FABLEX_ABI_MAJOR}.{FABLEX_ABI_MINOR}")
    })
}

fn candidate_from_value(val: serde_json::Value) -> ModCandidate {
    let manifest = ModManifest::from_json_value(val, None, None).expect("valid manifest");
    ModCandidate {
        manifest,
        mod_dir: None,
        manifest_path: None,
    }
}

fn make_weapons_doc() -> DataDocument {
    DataDocument::new(
        DataNode::new("Weapons")
            .with_child(
                DataNode::new("Weapon")
                    .with_attr("id", TypedValue::String("sword_iron".to_owned()))
                    .with_attr("tier", TypedValue::I32(1))
                    .with_attr("base_damage", TypedValue::F32(25.0))
                    .with_attr("durability", TypedValue::I32(100))
                    .with_attr("magic", TypedValue::Bool(false))
                    .with_attr("offset", TypedValue::Vec3([1.0, 2.0, 3.0]))
                    .with_attr("tag_hash", TypedValue::Hash(0xdead_beef)),
            )
            .with_child(
                DataNode::new("Weapon")
                    .with_attr("id", TypedValue::String("sword_steel".to_owned()))
                    .with_attr("tier", TypedValue::I32(2))
                    .with_attr("base_damage", TypedValue::F32(45.0))
                    .with_attr("durability", TypedValue::I32(150))
                    .with_attr("magic", TypedValue::Bool(false)),
            ),
    )
}

#[test]
fn diagnostics_catalog_roundtrip_and_serialization() {
    let codes = [
        ErrorCode::FxE101,
        ErrorCode::FxE102,
        ErrorCode::FxE103,
        ErrorCode::FxE104,
        ErrorCode::FxE108,
        ErrorCode::FxE109,
        ErrorCode::FxE110,
        ErrorCode::FxE111,
        ErrorCode::FxE112,
        ErrorCode::FxE113,
        ErrorCode::FxE114,
        ErrorCode::FxE115,
        ErrorCode::FxE116,
        ErrorCode::FxE117,
        ErrorCode::FxE201,
        ErrorCode::FxE202,
        ErrorCode::FxE203,
        ErrorCode::FxE205,
        ErrorCode::FxE209,
        ErrorCode::FxE210,
        ErrorCode::FxE214,
        ErrorCode::FxE215,
        ErrorCode::FxE216,
        ErrorCode::FxE220,
        ErrorCode::FxE221,
        ErrorCode::FxE222,
        ErrorCode::FxE223,
        ErrorCode::FxE224,
        ErrorCode::FxE225,
        ErrorCode::FxE226,
        ErrorCode::FxE227,
        ErrorCode::FxE228,
        ErrorCode::FxE229,
        ErrorCode::FxE230,
        ErrorCode::FxE231,
        ErrorCode::FxE232,
        ErrorCode::FxE233,
        ErrorCode::FxE234,
        ErrorCode::FxE235,
        ErrorCode::FxE236,
        ErrorCode::FxE302,
        ErrorCode::FxE303,
        ErrorCode::FxE304,
        ErrorCode::FxE310,
        ErrorCode::FxE312,
        ErrorCode::FxE401,
        ErrorCode::FxE402,
        ErrorCode::FxE405,
        ErrorCode::FxE406,
        ErrorCode::FxE407,
    ];
    for code in codes {
        let s = code.as_str();
        let parsed: ErrorCode = s.parse().expect("parse error code");
        assert_eq!(parsed, code);
        assert!(!code.catalog_summary().is_empty());
        let json_val = serde_json::to_value(code).expect("serialize code");
        assert_eq!(json_val, serde_json::Value::String(s.to_owned()));
        let back: ErrorCode = serde_json::from_value(json_val).expect("deserialize code");
        assert_eq!(back, code);
    }
    assert!("FX-E999".parse::<ErrorCode>().is_err());

    let d = fablex_scene::Diagnostic::new(
        ErrorCode::FxE205,
        Severity::Info,
        "",
        vec!["mod_a".into(), "".into(), "mod_a".into(), "mod_b".into()],
        "Scalar LWW",
        "Keep priority",
    )
    .with_location("data/weapons.bxml");
    assert_eq!(d.mods, vec!["mod_a", "mod_b"]);
    assert_eq!(d.location.as_deref(), Some("data/weapons.bxml"));
    let v = serde_json::to_value(&d).expect("serialize diag");
    assert_eq!(v["code"], "FX-E205");
    assert_eq!(v["severity"], "info");
}

#[test]
fn schema_parity_valid_and_invalid_fixtures() {
    let manifest_schema = load_schema("manifest.schema.json");
    let manifest_validator = jsonschema::validator_for(&manifest_schema).expect("manifest schema");

    let valid_manifest = json!({
        "schema_version": 1,
        "mod_id": "combat_overhaul",
        "name": "Combat Overhaul",
        "version": "1.2.3",
        "author": "Author",
        "abi_version": "0.3",
        "required_domains": {
            "combat": "0.1.0",
            "character": "0.1.0"
        },
        "game_build_range": ">=1.0.0",
        "dependencies": {
            "base_lib": "^1.0.0"
        },
        "optional_dependencies": {
            "ui_plus": ">=0.2.0"
        },
        "load_after": ["base_lib"],
        "exclusive_paths": ["data/combat/settings.bxml"],
        "tiers": {
            "patches": ["patches/weapons.patch.json"],
            "scripts": ["scripts/main.lua"]
        },
        "lua_limits": {
            "max_memory_bytes": 131072,
            "max_instructions_per_call": 50000
        },
        "keybinds": [
            { "id": "dodge_roll", "default_key": "Space", "label": "Dodge Roll" }
        ]
    });
    let errs: Vec<String> = manifest_validator
        .iter_errors(&valid_manifest)
        .map(|e| format!("{} at {}", e, e.instance_path()))
        .collect();
    assert!(errs.is_empty(), "schema errors: {errs:?}");
    assert!(ModManifest::from_json_value(valid_manifest, None, None).is_ok());

    let bad_mod_id = json!({
        "schema_version": 1,
        "mod_id": "Bad-Mod-ID!",
        "name": "Bad",
        "version": "1.0.0",
        "author": "A",
        "abi_version": "0.3"
    });
    assert!(!manifest_validator.is_valid(&bad_mod_id));
    let err = ModManifest::from_json_value(bad_mod_id, None, None).unwrap_err();
    assert_eq!(err.code, ErrorCode::FxE101);

    let patch_schema = load_schema("patch.schema.json");
    let patch_validator = jsonschema::validator_for(&patch_schema).expect("patch schema");
    let valid_patch = json!({
        "schema_version": 1,
        "target": "data/combat/weapons.bxml",
        "operations": [
            {
                "op": "multiply",
                "path": "Weapons/Weapon[@id='sword_iron']/@base_damage",
                "value": 1.5,
                "value_type": "f32"
            },
            {
                "op": "clamp",
                "path": "Weapons/Weapon[@id='sword_iron']/@durability",
                "min": 50,
                "max": 200
            }
        ]
    });
    assert!(patch_validator.is_valid(&valid_patch));
    assert!(PatchDocument::from_json_value(valid_patch, "combat_overhaul", None).is_ok());

    let load_order_schema = load_schema("load_order.schema.json");
    let lo_validator = jsonschema::validator_for(&load_order_schema).expect("load_order schema");
    let valid_lo = json!({
        "schema_version": 1,
        "generated_by": "mo2",
        "generated_at": "2026-12-09T18:00:00Z",
        "mods": [
            { "mod_id": "base_lib", "priority": 0, "enabled": true },
            { "mod_id": "combat_overhaul", "priority": 1, "enabled": true }
        ]
    });
    assert!(lo_validator.is_valid(&valid_lo));
    assert!(LoadOrderFile::from_json_value(valid_lo, None).is_ok());

    let invalid_date_lo = json!({
        "schema_version": 1,
        "generated_by": "cli",
        "generated_at": "2026-02-30T12:00:00Z",
        "mods": []
    });
    let err = LoadOrderFile::from_json_value(invalid_date_lo, None).unwrap_err();
    assert_eq!(err.code, ErrorCode::FxE112);
}

#[test]
fn load_order_solver_mo2_and_standalone_toposort_and_errors() {
    // 1. Standalone deterministic topological fallback + lex tie-break
    let mut m_zebra = minimal_manifest_value("zebra_mod");
    m_zebra["load_after"] = json!(["alpha_mod"]);
    let m_alpha = minimal_manifest_value("alpha_mod");
    let m_beta = minimal_manifest_value("beta_mod");
    let mut m_gamma = minimal_manifest_value("gamma_mod");
    m_gamma["dependencies"] = json!({ "beta_mod": "^1.0.0" });

    let candidates = vec![
        candidate_from_value(m_zebra),
        candidate_from_value(m_gamma),
        candidate_from_value(m_alpha.clone()),
        candidate_from_value(m_beta.clone()),
    ];
    let solved = LoadOrderSolver::solve(&candidates, Vec::new(), &SolveOptions::default());
    assert!(
        solved.diagnostics.is_empty(),
        "unexpected diags: {:?}",
        solved.diagnostics
    );
    // Available at root: alpha_mod, beta_mod -> alpha first (lex), then beta, then lex(gamma, zebra) -> gamma, zebra
    assert_eq!(
        solved.load_order_ids,
        vec!["alpha_mod", "beta_mod", "gamma_mod", "zebra_mod"]
    );

    // 2. MO2 load_order overrides standalone priority and disables disabled mods
    let lo = LoadOrderFile {
        schema_uri: None,
        schema_version: 1,
        generated_by: LoadOrderGenerator::Mo2,
        generated_at: "2026-12-09T18:00:00Z".to_owned(),
        profile: Some("Default".to_owned()),
        game_root: None,
        mods: vec![
            LoadOrderEntry {
                mod_id: "beta_mod".to_owned(),
                priority: 0,
                enabled: true,
                staging_dir: None,
                real_path: Some("/mods/beta".to_owned()),
                source_mod_name: Some("Beta".to_owned()),
            },
            LoadOrderEntry {
                mod_id: "alpha_mod".to_owned(),
                priority: 1,
                enabled: true,
                staging_dir: None,
                real_path: None,
                source_mod_name: None,
            },
            LoadOrderEntry {
                mod_id: "gamma_mod".to_owned(),
                priority: 2,
                enabled: false,
                staging_dir: None,
                real_path: None,
                source_mod_name: None,
            },
            LoadOrderEntry {
                mod_id: "zebra_mod".to_owned(),
                priority: 3,
                enabled: true,
                staging_dir: None,
                real_path: None,
                source_mod_name: None,
            },
        ],
    };
    let solved_mo2 = LoadOrderSolver::solve(
        &candidates,
        Vec::new(),
        &SolveOptions {
            load_order: Some(LoadOrderInput::Parsed(lo)),
            ..Default::default()
        },
    );
    assert!(solved_mo2.diagnostics.is_empty());
    assert_eq!(
        solved_mo2.load_order_ids,
        vec!["beta_mod", "alpha_mod", "zebra_mod"]
    );
    assert_eq!(
        solved_mo2.ordered_mods[0].real_path.as_deref(),
        Some("/mods/beta")
    );

    // 3. 3-node cycle -> FX-E104
    let mut cyc_a = minimal_manifest_value("cyc_a");
    cyc_a["dependencies"] = json!({ "cyc_c": ">=1.0.0" });
    let mut cyc_b = minimal_manifest_value("cyc_b");
    cyc_b["dependencies"] = json!({ "cyc_a": ">=1.0.0" });
    let mut cyc_c = minimal_manifest_value("cyc_c");
    cyc_c["load_after"] = json!(["cyc_b"]);
    let cyc_res = LoadOrderSolver::solve(
        &[
            candidate_from_value(cyc_a),
            candidate_from_value(cyc_b),
            candidate_from_value(cyc_c),
        ],
        Vec::new(),
        &SolveOptions::default(),
    );
    assert!(cyc_res
        .diagnostics
        .iter()
        .any(|d| d.code == ErrorCode::FxE104 && d.mods.contains(&"cyc_a".to_owned())));

    // 4. FX-E102 missing dep & version mismatch, FX-E103 build mismatch, FX-E108 ABI, FX-E109 domain
    let mut broken = minimal_manifest_value("broken_mod");
    broken["dependencies"] = json!({ "missing_dep": "^1.0.0", "alpha_mod": "^2.0.0" });
    broken["game_build_range"] = json!(">=2.0.0");
    broken["required_domains"] = json!({ "combat": "0.1.0" });

    let bad_abi_str = format!("{}.0", FABLEX_ABI_MAJOR + 5);
    assert!(bad_abi_str
        .parse::<AbiVersion>()
        .is_ok_and(|v| !v.is_compatible_with_host()));

    let mut domains = BTreeMap::new();
    domains.insert(DomainId::Combat, false);

    let err_solve = LoadOrderSolver::solve(
        &[
            candidate_from_value(m_alpha),
            candidate_from_value(broken),
            // A non-native mod with an out-of-range abi_version loads cleanly (#266).
            ModCandidate {
                manifest: ModManifest {
                    abi_version: Some(bad_abi_str.clone()),
                    ..ModManifest::from_json_value(
                        minimal_manifest_value("non_native_abi_mod"),
                        None,
                        None,
                    )
                    .expect("base manifest")
                },
                mod_dir: None,
                manifest_path: None,
            },
            // A native plugin mod with an out-of-range abi_version triggers FX-E108.
            ModCandidate {
                manifest: ModManifest {
                    abi_version: Some(bad_abi_str),
                    tiers: Some(fablex_scene::TiersConfig {
                        plugins: vec![fablex_bridge_api::VPath::new("plugins/bad.dll").unwrap()],
                        ..Default::default()
                    }),
                    ..ModManifest::from_json_value(
                        minimal_manifest_value("bad_abi_mod"),
                        None,
                        None,
                    )
                    .expect("base manifest")
                },
                mod_dir: None,
                manifest_path: None,
            },
        ],
        Vec::new(),
        &SolveOptions {
            load_order: None,
            game_build: Some("1.0.5".to_owned()),
            available_domains: Some(domains),
            ..Default::default()
        },
    );
    let codes: BTreeSet<ErrorCode> = err_solve.diagnostics.iter().map(|d| d.code).collect();
    assert!(codes.contains(&ErrorCode::FxE102), "got {codes:?}");
    assert!(codes.contains(&ErrorCode::FxE103), "got {codes:?}");
    assert!(codes.contains(&ErrorCode::FxE108), "got {codes:?}");
    assert!(codes.contains(&ErrorCode::FxE109), "got {codes:?}");
    assert!(
        !err_solve
            .diagnostics
            .iter()
            .any(|d| d.code == ErrorCode::FxE108
                && d.mods.contains(&"non_native_abi_mod".to_owned())),
        "non-native mod must not trigger FX-E108: {:?}",
        err_solve.diagnostics
    );
}

#[test]
fn keyed_path_rejects_positional_indices_and_supports_multi_predicates() {
    for bad in [
        "Weapons/Weapon[0]/@base_damage",
        "Weapons/Weapon[3]",
        "Weapons/Weapon[last()]/@tier",
        "Weapons/Weapon[]",
        "/Weapons/Weapon",
        "Weapons//Weapon",
        "Weapons/Weapon/",
        "@base_damage",
        "",
    ] {
        assert!(
            KeyedPath::parse(bad).is_err(),
            "selector `{bad}` should have failed FX-E201"
        );
    }

    let ok = KeyedPath::parse("Weapons/Weapon[@tier='2' and @id='sword_steel']/@base_damage")
        .expect("valid keyed selector");
    assert_eq!(ok.segments.len(), 2);
    assert_eq!(ok.target_attr(), Some("base_damage"));

    let doc = make_weapons_doc();
    let matched = ok.resolve_node_paths(&doc);
    assert_eq!(matched, vec![vec![1]]);
}

#[test]
fn patch_engine_all_11_ops_coercion_and_when_guards() {
    let mut doc = make_weapons_doc();
    let mut loaded = BTreeSet::new();
    loaded.insert("mod_alpha".to_owned());
    loaded.insert("mod_beta".to_owned());

    let p_json = json!({
        "schema_version": 1,
        "target": "data/weapons.bxml",
        "operations": [
            // 1. multiply
            {
                "op": "multiply",
                "path": "Weapons/Weapon[@id='sword_iron']/@base_damage",
                "value": 1.2,
                "comment": "20% buff"
            },
            // 2. add (composes cleanly with multiply)
            {
                "op": "add",
                "path": "Weapons/Weapon[@id='sword_iron']/@base_damage",
                "value": 10.0,
                "comment": "+10 flat"
            },
            // 3. clamp
            {
                "op": "clamp",
                "path": "Weapons/Weapon[@id='sword_iron']/@durability",
                "min": 10,
                "max": 80
            },
            // 4. set with when guard (passes)
            {
                "op": "set",
                "path": "Weapons/Weapon[@id='sword_iron']/@magic",
                "value": true,
                "value_type": "bool",
                "when": {
                    "all": [
                        { "mod_loaded": "mod_alpha" },
                        { "mod_not_loaded": "mod_blocked" },
                        { "build_gte": "1.0.0" },
                        { "attr_equals": { "path": "Weapons/Weapon[@id='sword_iron']/@tier", "value": 1 } }
                    ]
                }
            },
            // skipped when guard
            {
                "op": "set",
                "path": "Weapons/Weapon[@id='sword_steel']/@tier",
                "value": 99,
                "when": { "not": { "mod_loaded": "mod_alpha" } }
            },
            // 5. merge_attrs
            {
                "op": "merge_attrs",
                "path": "Weapons/Weapon[@id='sword_steel']",
                "value": { "rarity": "rare", "crit_chance": 0.15 }
            },
            // 6. append
            {
                "op": "append",
                "path": "Weapons",
                "value": { "tag": "Weapon", "attrs": { "id": "sword_gold", "tier": 3 } }
            },
            // 7. prepend
            {
                "op": "prepend",
                "path": "Weapons",
                "value": { "tag": "Weapon", "attrs": { "id": "dagger_wood", "tier": 0 } }
            },
            // 8. insert_before
            {
                "op": "insert_before",
                "path": "Weapons/Weapon[@id='sword_steel']",
                "value": { "tag": "Weapon", "attrs": { "id": "sword_bronze", "tier": 1 } }
            },
            // 9. insert_after
            {
                "op": "insert_after",
                "path": "Weapons/Weapon[@id='sword_steel']",
                "value": { "tag": "Weapon", "attrs": { "id": "sword_silver", "tier": 2 } }
            },
            // 10. upsert (inserts missing node)
            {
                "op": "upsert",
                "path": "Weapons/Weapon[@id='sword_diamond']",
                "value": { "tag": "Weapon", "attrs": { "id": "sword_diamond", "tier": 5 } }
            },
            // 11. remove an attribute then remove temp node
            {
                "op": "remove",
                "path": "Weapons/Weapon[@id='sword_steel']/@crit_chance"
            },
            {
                "op": "remove",
                "path": "Weapons/Weapon[@id='dagger_wood']"
            }
        ]
    });
    let patch_doc = PatchDocument::from_json_value(p_json, "mod_alpha", None).expect("patch doc");
    let vpath = VPath::new("data/weapons.bxml").expect("vpath");
    let res = PatchEngine::apply_to_document(
        &vpath,
        &doc,
        &[ModPatch {
            mod_id: "mod_alpha".to_owned(),
            source_location: Some("patches/test.patch.json".to_owned()),
            document: patch_doc,
        }],
        &loaded,
        Some("1.2.0"),
    );
    assert!(
        res.diagnostics.is_empty(),
        "unexpected diagnostics: {:?}",
        res.diagnostics
    );
    doc = res.document.expect("patched document");
    let child_ids: Vec<&str> = doc
        .root
        .children
        .iter()
        .map(|c| match c.attributes.get("id") {
            Some(TypedValue::String(s)) => s.as_str(),
            _ => "",
        })
        .collect();
    assert_eq!(
        child_ids,
        vec![
            "sword_iron",
            "sword_bronze",
            "sword_steel",
            "sword_silver",
            "sword_gold",
            "sword_diamond"
        ]
    );

    let iron = &doc.root.children[0];
    // Phased value law: (25 + 10) * 1.2 = 42.0 (Additive before Multiplicative).
    assert_eq!(
        iron.attributes.get("base_damage"),
        Some(&TypedValue::F32(42.0))
    );
    assert_eq!(
        iron.attributes.get("durability"),
        Some(&TypedValue::I32(80))
    );
    assert_eq!(iron.attributes.get("magic"), Some(&TypedValue::Bool(true)));

    let steel = &doc.root.children[2];
    assert_eq!(steel.attributes.get("tier"), Some(&TypedValue::I32(2)));
    assert_eq!(
        steel.attributes.get("rarity"),
        Some(&TypedValue::String("rare".to_owned()))
    );
    assert!(!steel.attributes.contains_key("crit_chance"));

    // Verify phase-ordered provenance trace chain (Additive -> Multiplicative).
    let chain = res
        .provenance
        .format_chain("Weapons/Weapon[@id='sword_iron']/@base_damage");
    assert!(chain.contains("base(25.0)"), "chain={chain}");
    let add_pos = chain
        .find("mod_alpha(+10.0 => 35.0)")
        .expect("missing additive step");
    let mul_pos = chain
        .find("mod_alpha(*1.2 => 42.0)")
        .expect("missing multiplicative step");
    assert!(
        add_pos < mul_pos,
        "expected Additive before Multiplicative: {chain}"
    );

    // Coercion error test (FX-E202)
    assert!(coerce_json_value(&json!("not_a_number"), Some(ValueType::I32), None).is_err());
    assert!(coerce_json_value(&json!("0xDEADBEEF"), Some(ValueType::Hash), None).is_ok());
}

#[test]
fn patch_conflict_matrix_and_missing_multi_match_diagnostics() {
    let doc = make_weapons_doc();
    let vpath = VPath::new("data/weapons.bxml").expect("vpath");
    let loaded = BTreeSet::new();

    // mod_a: multiply + append distinct + set(LWW) + remove sword_steel
    let p_a = PatchDocument::from_json_value(
        json!({
            "schema_version": 1,
            "target": "data/weapons.bxml",
            "operations": [
                {
                    "op": "multiply",
                    "path": "Weapons/Weapon[@id='sword_iron']/@base_damage",
                    "value": 1.2
                },
                {
                    "op": "set",
                    "path": "Weapons/Weapon[@id='sword_iron']/@durability",
                    "value": 120
                },
                {
                    "op": "set",
                    "path": "Weapons/Weapon[@id='sword_iron']/@magic",
                    "value": true,
                    "exclusive": true
                },
                {
                    "op": "append",
                    "path": "Weapons",
                    "value": { "tag": "Weapon", "attrs": { "id": "extra_a" } }
                },
                {
                    "op": "remove",
                    "path": "Weapons/Weapon[@id='sword_steel']"
                }
            ]
        }),
        "mod_a",
        None,
    )
    .unwrap();

    // mod_b: add(+10) + append distinct + set(LWW -> FX-E205) + collide exclusive(FX-E209)
    // + touch removed subtree(FX-E216) + zero match(FX-E214) + multi match(FX-E215) + bad type(FX-E202)
    let p_b = PatchDocument::from_json_value(
        json!({
            "schema_version": 1,
            "target": "data/weapons.bxml",
            "operations": [
                {
                    "op": "add",
                    "path": "Weapons/Weapon[@id='sword_iron']/@base_damage",
                    "value": 10.0
                },
                {
                    "op": "set",
                    "path": "Weapons/Weapon[@id='sword_iron']/@durability",
                    "value": 140
                },
                {
                    "op": "set",
                    "path": "Weapons/Weapon[@id='sword_iron']/@magic",
                    "value": false
                },
                {
                    "op": "append",
                    "path": "Weapons",
                    "value": { "tag": "Weapon", "attrs": { "id": "extra_b" } }
                },
                {
                    "op": "set",
                    "path": "Weapons/Weapon[@id='sword_steel']/@tier",
                    "value": 9
                },
                {
                    "op": "set",
                    "path": "Weapons/Weapon[@id='nonexistent']/@tier",
                    "value": 2,
                    "on_missing": "warn"
                },
                {
                    "op": "set",
                    "path": "Weapons/Weapon/@tier",
                    "value": 7
                },
                {
                    "op": "set",
                    "path": "Weapons/Weapon[@id='sword_iron']/@tier",
                    "value": "bad_string_for_int"
                }
            ]
        }),
        "mod_b",
        None,
    )
    .unwrap();

    let res = PatchEngine::apply_to_document(
        &vpath,
        &doc,
        &[
            ModPatch {
                mod_id: "mod_a".to_owned(),
                source_location: None,
                document: p_a,
            },
            ModPatch {
                mod_id: "mod_b".to_owned(),
                source_location: None,
                document: p_b,
            },
        ],
        &loaded,
        None,
    );

    let out = res.document.unwrap();
    let iron = &out.root.children[0];
    // Phased value law: (25 + 10) * 1.2 = 42.0!
    assert_eq!(
        iron.attributes.get("base_damage"),
        Some(&TypedValue::F32(42.0))
    );
    // LWW won for durability
    assert_eq!(
        iron.attributes.get("durability"),
        Some(&TypedValue::I32(140))
    );
    // exclusive kept mod_a's magic=true
    assert_eq!(iron.attributes.get("magic"), Some(&TypedValue::Bool(true)));

    let codes: BTreeSet<ErrorCode> = res.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.contains(&ErrorCode::FxE205),
        "missing FX-E205 in {codes:?}"
    );
    assert!(
        codes.contains(&ErrorCode::FxE209),
        "missing FX-E209 in {codes:?}"
    );
    assert!(
        codes.contains(&ErrorCode::FxE216),
        "missing FX-E216 in {codes:?}"
    );
    assert!(
        codes.contains(&ErrorCode::FxE214),
        "missing FX-E214 in {codes:?}"
    );
    assert!(
        codes.contains(&ErrorCode::FxE215),
        "missing FX-E215 in {codes:?}"
    );
    assert!(
        codes.contains(&ErrorCode::FxE202),
        "missing FX-E202 in {codes:?}"
    );
}

#[test]
fn ten_mods_with_mixed_ops_give_byte_identical_documents_across_shuffled_load_orders() {
    let base_doc = DataDocument::new(
        DataNode::new("Weapons").with_child(
            DataNode::new("Weapon")
                .with_attr("id", TypedValue::String("sword_iron".to_owned()))
                .with_attr("damage", TypedValue::F32(25.0))
                .with_attr("price", TypedValue::I32(100))
                .with_attr("offset", TypedValue::Vec3([1.0, 2.0, 3.0])),
        ),
    );
    let vpath = VPath::new("data/weapons.bxml").unwrap();

    // Ten distinct mods performing mixed add, multiply, clamp (and one single override) on
    // shared scalar, integer, and vec3 cells.
    let raw_specs: [(&str, serde_json::Value); 10] = [
        (
            "m0",
            json!([{"op": "add", "path": "Weapons/Weapon[@id='sword_iron']/@damage", "value": 3.5}]),
        ),
        (
            "m1",
            json!([{"op": "multiply", "path": "Weapons/Weapon[@id='sword_iron']/@damage", "value": 1.15}]),
        ),
        (
            "m2",
            json!([{"op": "add", "path": "Weapons/Weapon[@id='sword_iron']/@damage", "value": 6.5}]),
        ),
        (
            "m3",
            json!([{"op": "multiply", "path": "Weapons/Weapon[@id='sword_iron']/@damage", "value": 1.1}]),
        ),
        (
            "m4",
            json!([{"op": "clamp", "path": "Weapons/Weapon[@id='sword_iron']/@damage", "min": 10.0, "max": 100.0}]),
        ),
        (
            "m5",
            json!([
                {"op": "set", "path": "Weapons/Weapon[@id='sword_iron']/@price", "value": 120},
                {"op": "add", "path": "Weapons/Weapon[@id='sword_iron']/@offset", "value": [0.5, -0.5, 1.0]}
            ]),
        ),
        (
            "m6",
            json!([
                {"op": "add", "path": "Weapons/Weapon[@id='sword_iron']/@price", "value": 15},
                {"op": "multiply", "path": "Weapons/Weapon[@id='sword_iron']/@offset", "value": [2.0, 3.0, 0.5]}
            ]),
        ),
        (
            "m7",
            json!([{"op": "multiply", "path": "Weapons/Weapon[@id='sword_iron']/@price", "value": 1.1}]),
        ),
        (
            "m8",
            json!([{"op": "clamp", "path": "Weapons/Weapon[@id='sword_iron']/@price", "min": 50, "max": 200}]),
        ),
        (
            "m9",
            json!([
                {"op": "add", "path": "Weapons/Weapon[@id='sword_iron']/@price", "value": 5},
                {"op": "clamp", "path": "Weapons/Weapon[@id='sword_iron']/@offset", "min": 0.0, "max": 5.0}
            ]),
        ),
    ];

    let all_patches: Vec<ModPatch> = raw_specs
        .iter()
        .map(|(id, ops)| ModPatch {
            mod_id: (*id).to_owned(),
            source_location: None,
            document: PatchDocument::from_json_value(
                json!({
                    "schema_version": 1,
                    "target": "data/weapons.bxml",
                    "operations": ops
                }),
                id,
                None,
            )
            .unwrap(),
        })
        .collect();
    let loaded: BTreeSet<String> = all_patches.iter().map(|p| p.mod_id.clone()).collect();

    // Deterministic LCG shuffles across 64 distinct permutations of the 10 mods.
    let mut seed: u64 = 0x5EED_F010_1234_5678;
    let mut baseline_bytes: Option<Vec<u8>> = None;
    let mut indices: Vec<usize> = (0..10).collect();

    for iter in 0..64 {
        if iter > 0 {
            for i in (1..indices.len()).rev() {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let j = ((seed >> 33) as usize) % (i + 1);
                indices.swap(i, j);
            }
        }
        let ordered: Vec<ModPatch> = indices.iter().map(|&i| all_patches[i].clone()).collect();
        let res = PatchEngine::apply_to_document(&vpath, &base_doc, &ordered, &loaded, None);
        assert!(
            res.diagnostics.is_empty(),
            "iter {iter}: {:?}",
            res.diagnostics
        );
        let bytes = serde_json::to_vec(&res.document.unwrap()).unwrap();
        if let Some(ref expected) = baseline_bytes {
            assert_eq!(&bytes, expected, "permutation {indices:?} differed");
        } else {
            baseline_bytes = Some(bytes);
        }
    }
}

#[test]
fn attribute_remove_wins_cleanly_and_node_remove_emits_fx_e216_in_either_order() {
    let base_doc = make_weapons_doc();
    let vpath = VPath::new("data/weapons.bxml").unwrap();
    let loaded = BTreeSet::new();

    // 1. Attribute remove + numeric add drops the add cleanly (with FX-E216) instead of fabricating 0+10.
    let remover = ModPatch {
        mod_id: "mod_rm".to_owned(),
        source_location: None,
        document: PatchDocument::from_json_value(
            json!({
                "schema_version": 1,
                "target": "data/weapons.bxml",
                "operations": [
                    {"op": "remove", "path": "Weapons/Weapon[@id='sword_iron']/@base_damage"}
                ]
            }),
            "mod_rm",
            None,
        )
        .unwrap(),
    };
    let adder = ModPatch {
        mod_id: "mod_add".to_owned(),
        source_location: None,
        document: PatchDocument::from_json_value(
            json!({
                "schema_version": 1,
                "target": "data/weapons.bxml",
                "operations": [
                    {"op": "add", "path": "Weapons/Weapon[@id='sword_iron']/@base_damage", "value": 10.0}
                ]
            }),
            "mod_add",
            None,
        )
        .unwrap(),
    };
    for pair in [
        vec![remover.clone(), adder.clone()],
        vec![adder.clone(), remover.clone()],
    ] {
        let res = PatchEngine::apply_to_document(&vpath, &base_doc, &pair, &loaded, None);
        let out = res.document.unwrap();
        assert!(!out.root.children[0].attributes.contains_key("base_damage"));
        assert!(res.diagnostics.iter().any(|d| d.code == ErrorCode::FxE216));
    }

    // 2. Node remove in Pass 1 reports FX-E216 against an attribute patch in EITHER load order.
    let node_rm = ModPatch {
        mod_id: "mod_del_node".to_owned(),
        source_location: None,
        document: PatchDocument::from_json_value(
            json!({
                "schema_version": 1,
                "target": "data/weapons.bxml",
                "operations": [
                    {"op": "remove", "path": "Weapons/Weapon[@id='sword_steel']"}
                ]
            }),
            "mod_del_node",
            None,
        )
        .unwrap(),
    };
    let attr_patch = ModPatch {
        mod_id: "mod_edit_steel".to_owned(),
        source_location: None,
        document: PatchDocument::from_json_value(
            json!({
                "schema_version": 1,
                "target": "data/weapons.bxml",
                "operations": [
                    {"op": "add", "path": "Weapons/Weapon[@id='sword_steel']/@tier", "value": 2}
                ]
            }),
            "mod_edit_steel",
            None,
        )
        .unwrap(),
    };
    for pair in [
        vec![node_rm.clone(), attr_patch.clone()],
        vec![attr_patch.clone(), node_rm.clone()],
    ] {
        let res = PatchEngine::apply_to_document(&vpath, &base_doc, &pair, &loaded, None);
        assert!(
            res.diagnostics.iter().any(|d| d.code == ErrorCode::FxE216),
            "expected FX-E216 regardless of load order, got {:?}",
            res.diagnostics
        );
    }
}

#[test]
fn set_if_default_yields_silently_to_strong_set_and_unknown_ops_mention_newer_fablex() {
    let base_doc = make_weapons_doc();
    let vpath = VPath::new("data/weapons.bxml").unwrap();
    let loaded = BTreeSet::new();

    let weak = ModPatch {
        mod_id: "mod_weak".to_owned(),
        source_location: None,
        document: PatchDocument::from_json_value(
            json!({
                "schema_version": 1,
                "target": "data/weapons.bxml",
                "operations": [
                    {"op": "set_if_default", "path": "Weapons/Weapon[@id='sword_iron']/@base_damage", "value": 50.0}
                ]
            }),
            "mod_weak",
            None,
        )
        .unwrap(),
    };
    let strong = ModPatch {
        mod_id: "mod_strong".to_owned(),
        source_location: None,
        document: PatchDocument::from_json_value(
            json!({
                "schema_version": 1,
                "target": "data/weapons.bxml",
                "operations": [
                    {"op": "set", "path": "Weapons/Weapon[@id='sword_iron']/@base_damage", "value": 30.0}
                ]
            }),
            "mod_strong",
            None,
        )
        .unwrap(),
    };
    let mult = ModPatch {
        mod_id: "mod_mult".to_owned(),
        source_location: None,
        document: PatchDocument::from_json_value(
            json!({
                "schema_version": 1,
                "target": "data/weapons.bxml",
                "operations": [
                    {"op": "multiply", "path": "Weapons/Weapon[@id='sword_iron']/@base_damage", "value": 2.0}
                ]
            }),
            "mod_mult",
            None,
        )
        .unwrap(),
    };

    // Alone + multiply: weak override applies (50 * 2 = 100).
    let alone = PatchEngine::apply_to_document(
        &vpath,
        &base_doc,
        &[weak.clone(), mult.clone()],
        &loaded,
        None,
    );
    assert!(alone.diagnostics.is_empty());
    assert_eq!(
        alone.document.unwrap().root.children[0]
            .attributes
            .get("base_damage"),
        Some(&TypedValue::F32(100.0))
    );

    // Paired with strong `set` in EITHER load order: strong wins (30 * 2 = 60) with ZERO FX-E205!
    for pair in [
        vec![weak.clone(), strong.clone(), mult.clone()],
        vec![strong.clone(), weak.clone(), mult.clone()],
    ] {
        let res = PatchEngine::apply_to_document(&vpath, &base_doc, &pair, &loaded, None);
        assert!(
            res.diagnostics.iter().all(|d| d.code != ErrorCode::FxE205),
            "weak yielding to strong must not emit FX-E205: {:?}",
            res.diagnostics
        );
        assert_eq!(
            res.document.unwrap().root.children[0]
                .attributes
                .get("base_damage"),
            Some(&TypedValue::F32(60.0))
        );
    }

    // Unknown op / unknown field error mentions targeting a newer FableExt.
    let bad_op = PatchDocument::from_json_value(
        json!({
            "schema_version": 1,
            "target": "data/weapons.bxml",
            "operations": [{"op": "add_tag", "path": "Weapons/Weapon[@id='sword_iron']/@tags", "value": "sharp"}]
        }),
        "future_mod",
        None,
    )
    .unwrap_err();
    assert!(
        bad_op.why.contains("newer version of FableExt"),
        "why={}",
        bad_op.why
    );
}

#[test]
fn vfs_registry_and_check_mods_dir_end_to_end() {
    let vpath = VPath::new("data/weapons.bxml").unwrap();
    let mut vfs = VfsRegistry::new();
    // Scenario 1: earlier mod patches, later mod mounts whole-file asset -> FX-E210
    vfs.record_patch_target("patch_mod", vpath.clone());
    vfs.mount_asset(
        "asset_mod",
        vpath.clone(),
        OverrideSource::in_memory(&b"raw"[..]),
    );
    assert!(vfs
        .diagnostics()
        .iter()
        .any(|d| d.code == ErrorCode::FxE210 && d.severity == Severity::Warning));

    // Scenario 2: exclusive path conflict -> FX-E209
    let excl = VPath::new("data/exclusive.bxml").unwrap();
    vfs.claim_exclusive("owner_a", excl.clone());
    vfs.claim_exclusive("owner_b", excl);
    assert!(vfs
        .diagnostics()
        .iter()
        .any(|d| d.code == ErrorCode::FxE209 && d.severity == Severity::Error));

    // Scenario 3: full check_mods_dir with temp mod directory
    let tmp = TempDir::new().unwrap();
    let mod_a = tmp.path().join("mod_a");
    std::fs::create_dir_all(mod_a.join("patches")).unwrap();
    std::fs::write(
        mod_a.join("manifest.json"),
        serde_json::to_string_pretty(&minimal_manifest_value("mod_a")).unwrap(),
    )
    .unwrap();
    std::fs::write(
        mod_a.join("patches/weapons.patch.json"),
        serde_json::to_string_pretty(&json!({
            "schema_version": 1,
            "target": "data/weapons.bxml",
            "operations": [
                {
                    "op": "multiply",
                    "path": "Weapons/Weapon[@id='sword_iron']/@base_damage",
                    "value": 2.0
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let mod_b = tmp.path().join("mod_b");
    std::fs::create_dir_all(mod_b.join("assets/data")).unwrap();
    let mut mf_b = minimal_manifest_value("mod_b");
    mf_b["load_after"] = json!(["mod_a"]);
    std::fs::write(
        mod_b.join("manifest.json"),
        serde_json::to_string_pretty(&mf_b).unwrap(),
    )
    .unwrap();
    std::fs::write(mod_b.join("assets/data/weapons.bxml"), b"override").unwrap();

    std::fs::create_dir_all(tmp.path().join("_runtime")).unwrap();
    let discovered = discover_mods_dir(tmp.path()).unwrap();
    assert_eq!(discovered.candidates.len(), 2);

    let mut base_docs = BTreeMap::new();
    base_docs.insert(vpath.clone(), make_weapons_doc());

    let outcome = check_mods_dir(
        tmp.path(),
        &SceneCheckOptions {
            base_documents: base_docs,
            strict: true,
            ..Default::default()
        },
    );
    assert_eq!(outcome.report.load_order, vec!["mod_a", "mod_b"]);
    assert!(
        outcome
            .report
            .diagnostics
            .iter()
            .any(|d| d.code == ErrorCode::FxE210),
        "expected FX-E210 in {:?}",
        outcome.report.diagnostics
    );
    // Strict mode turns warning into ok=false!
    assert!(!outcome.report.ok);
    assert_eq!(
        outcome.patched_documents.get(&vpath).unwrap().root.children[0]
            .attributes
            .get("base_damage"),
        Some(&TypedValue::F32(50.0))
    );
}

#[test]
fn callback_multiplexer_priority_fifo_atomic_detach_and_concurrency() {
    let mux = Arc::new(CallbackMultiplexer::new());
    let log = Arc::new(Mutex::new(Vec::<&'static str>::new()));

    let l1 = Arc::clone(&log);
    let h_late = mux.register(
        "mod_late",
        HookPoint::Tick,
        20,
        Arc::new(move |_| {
            l1.lock().unwrap().push("late");
            HookControl::Continue
        }),
    );

    let l2 = Arc::clone(&log);
    let _h_early1 = mux.register(
        "mod_a",
        HookPoint::Tick,
        5,
        Arc::new(move |_| {
            l2.lock().unwrap().push("a_5");
            HookControl::Continue
        }),
    );

    let l3 = Arc::clone(&log);
    let _h_early2 = mux.register(
        "mod_b",
        HookPoint::Tick,
        5,
        Arc::new(move |_| {
            l3.lock().unwrap().push("b_5");
            HookControl::Continue
        }),
    );

    let mut ctx = HookContext::tick(0.016);
    assert_eq!(
        mux.dispatch(&HookPoint::Tick, &mut ctx),
        HookControl::Continue
    );
    assert_eq!(*log.lock().unwrap(), vec!["a_5", "b_5", "late"]);

    // Swap mod_a callback to StopPropagation
    log.lock().unwrap().clear();
    let l4 = Arc::clone(&log);
    let _ = mux.replace_mod_callbacks(
        "mod_a",
        vec![(
            HookPoint::Tick,
            5,
            Arc::new(move |_| {
                l4.lock().unwrap().push("a_replaced_stop");
                HookControl::StopPropagation
            }),
        )],
    );
    assert_eq!(
        mux.dispatch(&HookPoint::Tick, &mut ctx),
        HookControl::StopPropagation
    );
    assert_eq!(*log.lock().unwrap(), vec!["b_5", "a_replaced_stop"]);

    assert!(mux.detach_handle(h_late));
    assert_eq!(mux.detach_mod("mod_a"), 1);

    // Concurrent read dispatch + writer mutations
    let mut joins = Vec::new();
    for _ in 0..4 {
        let m = Arc::clone(&mux);
        joins.push(thread::spawn(move || {
            for _ in 0..100 {
                let mut c = HookContext::tick(0.016);
                let _ = m.dispatch(&HookPoint::Tick, &mut c);
            }
        }));
    }
    for i in 0..20 {
        let _ = mux.replace_mod_callbacks(
            "mod_churn",
            vec![(HookPoint::Tick, i, Arc::new(|_| HookControl::Continue))],
        );
    }
    for j in joins {
        j.join().unwrap();
    }
    mux.detach_mod("mod_churn");
    assert_eq!(mux.count_for(&HookPoint::Tick), 1);
}

#[test]
fn transaction_log_lifo_rollback_and_commit() {
    let bridge = Arc::new(MockEngineBridge::new());
    let mux = Arc::new(CallbackMultiplexer::new());
    let tmp = TempDir::new().unwrap();
    let cache_file = tmp.path().join("patched.bxml");
    std::fs::write(&cache_file, b"cached").unwrap();

    let vpath = VPath::new("data/test.bxml").unwrap();
    let ov = bridge
        .mount_virtual_override(&vpath, OverrideSource::in_memory(&b"v1"[..]))
        .unwrap();
    let cb = bridge
        .register_callback(HookPoint::Tick, 0, Arc::new(|_| HookControl::Continue))
        .unwrap();
    let _mcb = mux.register(
        "mod_fail",
        HookPoint::WorldPreInit,
        0,
        Arc::new(|_| HookControl::Continue),
    );

    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let mut tx = TransactionLog::new();
    tx.record_bridge_override(
        Arc::clone(&bridge) as Arc<dyn EngineBridge>,
        ov,
        "data/test.bxml",
    );
    tx.record_bridge_callback(Arc::clone(&bridge) as Arc<dyn EngineBridge>, cb);
    tx.record_multiplexer_mod(Arc::clone(&mux), "mod_fail");
    tx.record_cache_file(&cache_file);
    let o1 = Arc::clone(&order);
    tx.record_custom("step_last", move || {
        o1.lock().unwrap().push("last_undone_first");
        Ok(())
    });

    let report = tx.rollback("on_world_pre_init fault", ["mod_fail".to_owned()]);
    assert!(report.cleanup_errors.is_empty());
    assert_eq!(report.diagnostic.code, ErrorCode::FxE407);
    assert_eq!(report.reverted_steps.len(), 5);
    assert_eq!(
        report.reverted_steps.first().map(String::as_str),
        Some("step_last")
    );
    assert!(!cache_file.exists());
    assert!(bridge.mounted_overrides().is_empty());
    assert_eq!(mux.count_for(&HookPoint::WorldPreInit), 0);

    // Commit disarms automatic rollback on drop
    let keep_file = tmp.path().join("keep.bxml");
    std::fs::write(&keep_file, b"ok").unwrap();
    let mut ok_tx = TransactionLog::new();
    ok_tx.record_cache_file(&keep_file);
    ok_tx.commit();
    assert!(keep_file.exists());
}

#[test]
fn excluded_mods_are_skipped_and_dependents_report_fx_e102() {
    let base = candidate_from_value(minimal_manifest_value("base_mod"));
    let mut dep_val = minimal_manifest_value("dependent_mod");
    dep_val["dependencies"] = json!({ "base_mod": ">=1.0.0" });
    let dependent = candidate_from_value(dep_val);
    let other = candidate_from_value(minimal_manifest_value("other_mod"));
    let candidates = vec![base, dependent, other];

    let excluded: BTreeSet<String> = ["base_mod".to_owned()].into_iter().collect();
    let standalone = LoadOrderSolver::solve(
        &candidates,
        Vec::new(),
        &SolveOptions {
            excluded_mods: excluded.clone(),
            ..Default::default()
        },
    );
    assert!(!standalone.load_order_ids.contains(&"base_mod".to_owned()));
    assert!(standalone.load_order_ids.contains(&"other_mod".to_owned()));
    let e102: Vec<_> = standalone
        .diagnostics
        .iter()
        .filter(|d| d.code == ErrorCode::FxE102)
        .collect();
    assert_eq!(e102.len(), 1, "{:?}", standalone.diagnostics);
    assert_eq!(e102[0].mods, vec!["dependent_mod".to_owned()]);

    // An explicit load order that still lists the excluded mod as enabled must not raise FX-E112.
    let lo = LoadOrderFile {
        schema_uri: None,
        schema_version: 1,
        generated_by: LoadOrderGenerator::Mo2,
        generated_at: "2026-12-10T00:00:00Z".to_owned(),
        profile: None,
        game_root: None,
        mods: ["base_mod", "other_mod"]
            .iter()
            .enumerate()
            .map(|(i, id)| LoadOrderEntry {
                mod_id: (*id).to_owned(),
                enabled: true,
                priority: i as _,
                staging_dir: None,
                real_path: None,
                source_mod_name: None,
            })
            .collect(),
    };
    let with_lo = LoadOrderSolver::solve(
        &candidates,
        Vec::new(),
        &SolveOptions {
            load_order: Some(LoadOrderInput::Parsed(lo)),
            excluded_mods: excluded,
            ..Default::default()
        },
    );
    assert_eq!(with_lo.load_order_ids, vec!["other_mod".to_owned()]);
    assert!(
        with_lo
            .diagnostics
            .iter()
            .all(|d| d.code != ErrorCode::FxE112),
        "{:?}",
        with_lo.diagnostics
    );
}

#[test]
fn multiplexer_registers_ten_thousand_hooks_without_copying_everything() {
    // Each registration used to copy and re-sort every callback of every hook point.
    let mux = CallbackMultiplexer::new();
    let points = [
        HookPoint::Tick,
        HookPoint::WorldReady,
        HookPoint::UiRender,
        HookPoint::MenuEvent,
    ];
    let start = std::time::Instant::now();
    for i in 0..10_000usize {
        let mod_id = format!("mod_{:03}", i % 250);
        let _ = mux.register(
            mod_id,
            points[i % points.len()].clone(),
            (i % 7) as i32,
            Arc::new(|_ctx: &mut HookContext| HookControl::Continue),
        );
    }
    let took = start.elapsed();
    assert!(took < std::time::Duration::from_secs(10), "took {took:?}");
    assert_eq!(mux.total_count(), 10_000);

    // Order is still (priority, registration order).
    let prios: Vec<i32> = mux
        .entries_for(&HookPoint::Tick)
        .into_iter()
        .map(|(_, _, p)| p)
        .collect();
    assert!(prios.windows(2).all(|w| w[0] <= w[1]));

    // Detaching one mod leaves the other hook points' lists untouched.
    assert_eq!(mux.detach_mod("mod_000"), 40);
    assert_eq!(mux.total_count(), 9_960);
}

#[test]
fn content_rating_schema_default_and_report_json() {
    let validator =
        jsonschema::validator_for(&load_schema("manifest.schema.json")).expect("manifest schema");
    for rating in ["general", "mature"] {
        let mut v = minimal_manifest_value("rated_mod");
        v["content_rating"] = json!(rating);
        assert!(validator.is_valid(&v), "{rating} must be accepted");
        let m = ModManifest::from_json_value(v, None, None).expect("valid");
        assert_eq!(m.content_rating.as_str(), rating);
    }
    for bad in [json!("adult"), json!("Mature"), json!(1), json!(null)] {
        let mut v = minimal_manifest_value("rated_mod");
        v["content_rating"] = bad.clone();
        assert!(
            !validator.is_valid(&v),
            "{bad} must be rejected by the schema"
        );
        assert!(
            ModManifest::from_json_value(v, None, None).is_err(),
            "{bad} must be rejected"
        );
    }
    let plain = ModManifest::from_json_value(minimal_manifest_value("plain_mod"), None, None)
        .expect("valid");
    assert_eq!(plain.content_rating, ContentRating::General);
    // The default is not written back out.
    let out = serde_json::to_value(&plain).expect("serialize");
    assert!(out.get("content_rating").is_none(), "{out}");

    let report = CheckReport::from_parts(vec!["a_mod".into(), "b_mod".into()], Vec::new(), false)
        .with_content_ratings([
            ("a_mod", ContentRating::Mature),
            ("b_mod", ContentRating::General),
        ]);
    let j = serde_json::to_value(&report).expect("serialize report");
    assert_eq!(
        j["content_ratings"],
        json!({ "a_mod": "mature", "b_mod": "general" })
    );
    assert_eq!(report.mature_mods(), vec!["a_mod"]);
    // Ratings never change the verdict.
    assert!(report.ok);
}

#[test]
fn interface_and_capability_requirements_report_fx_e110_and_fx_e111() {
    let validator =
        jsonschema::validator_for(&load_schema("manifest.schema.json")).expect("manifest schema");

    let mut provider_val = minimal_manifest_value("body_core");
    provider_val["provides"] = json!({ "bodies": "1.2.0" });
    assert!(validator.is_valid(&provider_val));
    let provider = candidate_from_value(provider_val);

    let consumer_with = |req: &str| {
        let mut v = minimal_manifest_value("a_consumer");
        v["requires_interfaces"] = json!({ "body_core/bodies": req });
        v["required_capabilities"] = json!(["actors.identity"]);
        assert!(validator.is_valid(&v), "{v}");
        candidate_from_value(v)
    };

    // Satisfied: provider loads first even though the consumer sorts earlier by name.
    let caps: BTreeSet<String> = ["core.interop", "actors.identity"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let ok = LoadOrderSolver::solve(
        &[consumer_with("^1.1"), provider.clone()],
        Vec::new(),
        &SolveOptions {
            available_capabilities: Some(caps.clone()),
            ..Default::default()
        },
    );
    assert!(ok.diagnostics.is_empty(), "{:?}", ok.diagnostics);
    assert_eq!(
        ok.load_order_ids,
        vec!["body_core".to_owned(), "a_consumer".to_owned()]
    );

    // Version too old.
    let old = LoadOrderSolver::solve(
        &[consumer_with("^2"), provider.clone()],
        Vec::new(),
        &SolveOptions {
            available_capabilities: Some(caps.clone()),
            ..Default::default()
        },
    );
    let e110: Vec<_> = old
        .diagnostics
        .iter()
        .filter(|d| d.code == ErrorCode::FxE110)
        .collect();
    assert_eq!(e110.len(), 1, "{:?}", old.diagnostics);
    assert_eq!(e110[0].mods, vec!["a_consumer".to_owned()]);

    // Provider missing entirely.
    let missing = LoadOrderSolver::solve(
        &[consumer_with("^1")],
        Vec::new(),
        &SolveOptions {
            available_capabilities: Some(caps),
            ..Default::default()
        },
    );
    assert!(missing
        .diagnostics
        .iter()
        .any(|d| d.code == ErrorCode::FxE110));

    // Capability absent; not checked at all when capabilities are unknown (None).
    let no_cap = LoadOrderSolver::solve(
        &[consumer_with("^1"), provider.clone()],
        Vec::new(),
        &SolveOptions {
            available_capabilities: Some(["core.interop".to_owned()].into_iter().collect()),
            ..Default::default()
        },
    );
    let e111: Vec<_> = no_cap
        .diagnostics
        .iter()
        .filter(|d| d.code == ErrorCode::FxE111)
        .collect();
    assert_eq!(e111.len(), 1, "{:?}", no_cap.diagnostics);
    assert_eq!(e111[0].mods, vec!["a_consumer".to_owned()]);
    let unknown = LoadOrderSolver::solve(
        &[consumer_with("^1"), provider],
        Vec::new(),
        &SolveOptions::default(),
    );
    assert!(unknown
        .diagnostics
        .iter()
        .all(|d| d.code != ErrorCode::FxE111));

    // Manifest validation: bad names are refused by both the schema and the parser.
    for (field, value) in [
        ("provides", json!({ "Bad Name": "1.0.0" })),
        ("provides", json!({ "bodies": "not-semver" })),
        ("requires_interfaces", json!({ "no_slash": "^1" })),
        ("requires_interfaces", json!({ "body_core/bodies": "???" })),
        ("required_capabilities", json!(["Not.Valid"])),
    ] {
        let mut v = minimal_manifest_value("bad_mod");
        v[field] = value.clone();
        assert!(
            ModManifest::from_json_value(v.clone(), None, None).is_err(),
            "{field}={value} must be rejected by the parser"
        );
        if field != "provides" || value.get("bodies").is_none() {
            assert!(
                !validator.is_valid(&v),
                "{field}={value} must be rejected by the schema"
            );
        }
    }
}

#[test]
fn issue266_abi_checked_only_for_native_plugins_with_directional_advice() {
    // Lua-only and data-only manifests with missing, old, and future abi_version all load cleanly.
    let mut missing_lua = json!({
        "schema_version": 1,
        "mod_id": "lua_no_abi",
        "name": "Lua No ABI",
        "version": "1.0.0",
        "tiers": { "scripts": ["scripts/init.lua"] }
    });
    let mut old_data = json!({
        "schema_version": 1,
        "mod_id": "data_old_abi",
        "name": "Data Old ABI",
        "version": "1.0.0",
        "abi_version": "0.1",
        "tiers": { "assets": true }
    });
    let mut future_lua = json!({
        "schema_version": 1,
        "mod_id": "lua_future_abi",
        "name": "Lua Future ABI",
        "version": "1.0.0",
        "abi_version": "9.0",
        "tiers": { "scripts": ["scripts/init.lua"] }
    });
    let solved_clean = LoadOrderSolver::solve(
        &[
            candidate_from_value(missing_lua.take()),
            candidate_from_value(old_data.take()),
            candidate_from_value(future_lua.take()),
        ],
        Vec::new(),
        &SolveOptions::default(),
    );
    assert!(
        solved_clean.diagnostics.is_empty(),
        "non-native mods must load without ABI errors: {:?}",
        solved_clean.diagnostics
    );
    assert_eq!(solved_clean.ordered_mods.len(), 3);

    // Native mods below the supported range and above the host ABI each get FX-E108 with directional advice.
    let too_old = json!({
        "schema_version": 1,
        "mod_id": "native_old",
        "name": "Native Old",
        "version": "1.0.0",
        "abi_version": "0.1",
        "tiers": { "plugins": ["plugins/old.dll"] }
    });
    let too_new = json!({
        "schema_version": 1,
        "mod_id": "native_new",
        "name": "Native New",
        "version": "1.0.0",
        "abi_version": "9.0",
        "tiers": { "plugins": ["plugins/new.dll"] }
    });
    let solved_native = LoadOrderSolver::solve(
        &[candidate_from_value(too_old), candidate_from_value(too_new)],
        Vec::new(),
        &SolveOptions::default(),
    );
    let old_diag = solved_native
        .diagnostics
        .iter()
        .find(|d| d.code == ErrorCode::FxE108 && d.mods == vec!["native_old"])
        .expect("old native mod must emit FX-E108");
    assert!(
        old_diag
            .how_to_fix
            .to_ascii_lowercase()
            .contains("update mod"),
        "expected 'update mod' advice, got: {}",
        old_diag.how_to_fix
    );
    let new_diag = solved_native
        .diagnostics
        .iter()
        .find(|d| d.code == ErrorCode::FxE108 && d.mods == vec!["native_new"])
        .expect("future native mod must emit FX-E108");
    assert!(
        new_diag
            .how_to_fix
            .to_ascii_lowercase()
            .contains("update fableext"),
        "expected 'update FableExt' advice, got: {}",
        new_diag.how_to_fix
    );
}

#[test]
fn issue267_requires_fablex_lenient_prepass_and_unknown_field_handling() {
    use fablex_scene::ManifestParseOptions;

    // 1. requires_fablex above running version gets FX-E116 ("update FableExt"), even when
    //    the manifest ALSO carries unknown fields added in a future release.
    let future_manifest = json!({
        "schema_version": 1,
        "mod_id": "future_mod",
        "name": "Future Mod",
        "version": "1.0.0",
        "requires_fablex": ">=2.0.0",
        "brand_new_future_field": { "enabled": true }
    });
    let runtime_opts = ManifestParseOptions {
        runtime_mode: true,
        fablex_version: Some("0.1.0".to_owned()),
    };
    let err_req = ModManifest::from_json_value_with_options(
        future_manifest.clone(),
        None,
        None,
        &runtime_opts,
    )
    .unwrap_err();
    assert_eq!(err_req.code, ErrorCode::FxE116);
    assert!(
        err_req
            .how_to_fix
            .to_ascii_lowercase()
            .contains("update fableext"),
        "{}",
        err_req.how_to_fix
    );

    // 2. Unknown field without requires_fablex: runtime mode emits FX-E117 ("may need a newer FableExt"),
    //    while strict mode (`fablex check`) rejects it as FX-E101.
    let unknown_only = json!({
        "schema_version": 1,
        "mod_id": "newer_field_mod",
        "name": "Newer Field Mod",
        "version": "1.0.0",
        "future_hook_mode": "v2"
    });
    let err_rt =
        ModManifest::from_json_value_with_options(unknown_only.clone(), None, None, &runtime_opts)
            .unwrap_err();
    assert_eq!(err_rt.code, ErrorCode::FxE117);
    assert!(
        err_rt.why.contains("may need a newer FableExt"),
        "{}",
        err_rt.why
    );
    assert!(err_rt.what.contains("future_hook_mode"), "{}", err_rt.what);

    let err_strict = ModManifest::from_json_value(unknown_only, None, None).unwrap_err();
    assert_eq!(err_strict.code, ErrorCode::FxE101);

    // 3. Satisfied requires_fablex loads cleanly.
    let ok_manifest = json!({
        "schema_version": 1,
        "mod_id": "compat_mod",
        "name": "Compat Mod",
        "version": "1.0.0",
        "requires_fablex": ">=0.1.0"
    });
    let parsed =
        ModManifest::from_json_value_with_options(ok_manifest, None, None, &runtime_opts).unwrap();
    assert_eq!(parsed.requires_fablex.as_deref(), Some(">=0.1.0"));
}

#[test]
fn manifest_conflicts_load_before_and_schema_uri() {
    // 1. `$schema`, `conflicts`, and `load_before` parse cleanly.
    let z_first = json!({
        "$schema": "./.fablex/schemas/manifest.schema.json",
        "schema_version": 1,
        "mod_id": "zeta_early",
        "name": "Zeta Early",
        "version": "1.0.0",
        "load_before": ["alpha_late"]
    });
    let a_late = json!({
        "$schema": "./.fablex/schemas/manifest.schema.json",
        "schema_version": 1,
        "mod_id": "alpha_late",
        "name": "Alpha Late",
        "version": "1.0.0"
    });
    let solved = LoadOrderSolver::solve(
        &[candidate_from_value(a_late), candidate_from_value(z_first)],
        Vec::new(),
        &SolveOptions::default(),
    );
    assert!(
        solved.diagnostics.is_empty(),
        "unexpected diagnostics: {:?}",
        solved.diagnostics
    );
    assert_eq!(solved.load_order_ids, vec!["zeta_early", "alpha_late"]);

    // 2. Mutual `load_before` creates a cycle (FX-E104).
    let cyc_a = json!({
        "schema_version": 1,
        "mod_id": "cyc_a",
        "name": "Cycle A",
        "version": "1.0.0",
        "load_before": ["cyc_b"]
    });
    let cyc_b = json!({
        "schema_version": 1,
        "mod_id": "cyc_b",
        "name": "Cycle B",
        "version": "1.0.0",
        "load_before": ["cyc_a"]
    });
    let solved_cycle = LoadOrderSolver::solve(
        &[candidate_from_value(cyc_a), candidate_from_value(cyc_b)],
        Vec::new(),
        &SolveOptions::default(),
    );
    assert!(
        solved_cycle
            .diagnostics
            .iter()
            .any(|d| d.code == ErrorCode::FxE104),
        "expected FX-E104 cycle diagnostic, got: {:?}",
        solved_cycle.diagnostics
    );

    // 3. Declared `conflicts` matching active mod version emits FX-E102.
    let mod_a = json!({
        "schema_version": 1,
        "mod_id": "combat_a",
        "name": "Combat A",
        "version": "1.2.0",
        "conflicts": { "combat_b": ">=1.0.0, <2.0.0" }
    });
    let mod_b = json!({
        "schema_version": 1,
        "mod_id": "combat_b",
        "name": "Combat B",
        "version": "1.5.0"
    });
    let solved_conflict = LoadOrderSolver::solve(
        &[candidate_from_value(mod_a), candidate_from_value(mod_b)],
        Vec::new(),
        &SolveOptions::default(),
    );
    assert!(
        solved_conflict
            .diagnostics
            .iter()
            .any(|d| d.code == ErrorCode::FxE102 && d.mods.contains(&"combat_a".to_owned())),
        "expected FX-E102 conflict diagnostic, got: {:?}",
        solved_conflict.diagnostics
    );

    // 4. Non-matching conflict version range is allowed.
    let mod_a2 = json!({
        "schema_version": 1,
        "mod_id": "combat_a",
        "name": "Combat A",
        "version": "1.2.0",
        "conflicts": { "combat_b": "<1.0.0" }
    });
    let mod_b2 = json!({
        "schema_version": 1,
        "mod_id": "combat_b",
        "name": "Combat B",
        "version": "1.5.0"
    });
    let solved_ok = LoadOrderSolver::solve(
        &[candidate_from_value(mod_a2), candidate_from_value(mod_b2)],
        Vec::new(),
        &SolveOptions::default(),
    );
    assert!(
        solved_ok.diagnostics.is_empty(),
        "unexpected conflict diagnostic: {:?}",
        solved_ok.diagnostics
    );

    // 5. Self-conflict and self-load_before are rejected by manifest validation.
    let self_conflict = json!({
        "schema_version": 1,
        "mod_id": "self_bad",
        "name": "Self Bad",
        "version": "1.0.0",
        "conflicts": { "self_bad": "*" }
    });
    assert!(ModManifest::from_json_value(self_conflict, None, None).is_err());

    let self_before = json!({
        "schema_version": 1,
        "mod_id": "self_before",
        "name": "Self Before",
        "version": "1.0.0",
        "load_before": ["self_before"]
    });
    assert!(ModManifest::from_json_value(self_before, None, None).is_err());
}

#[test]
fn config_driven_tier1_patches_bind_and_gate_from_toml() {
    let tmp = TempDir::new().unwrap();
    let mods_dir = tmp.path();
    let mod_dir = mods_dir.join("cfg_economy");
    std::fs::create_dir_all(mod_dir.join("patches")).unwrap();
    std::fs::create_dir_all(mods_dir.join("_config")).unwrap();

    std::fs::write(
        mod_dir.join("manifest.json"),
        serde_json::to_string_pretty(&json!({
            "$schema": "./.fablex/schemas/manifest.schema.json",
            "schema_version": 1,
            "mod_id": "cfg_economy",
            "name": "Config Economy",
            "version": "1.0.0",
            "tiers": { "patches": ["patches/economy.patch.json"] }
        }))
        .unwrap(),
    )
    .unwrap();

    std::fs::write(
        mod_dir.join("config.defaults.toml"),
        "[general]\nenabled = true\nmode = \"hard\"\n[economy]\nprice_mult = 1.5\nsurcharge = 10\n",
    )
    .unwrap();

    std::fs::write(
        mod_dir.join("patches/economy.patch.json"),
        serde_json::to_string_pretty(&json!({
            "$schema": "../.fablex/schemas/patch.schema.json",
            "schema_version": 1,
            "target": "Media/Data/Economy.bxml",
            "operations": [
                {
                    "op": "multiply",
                    "path": "Economy/Item[@id='sword']/@price",
                    "value": 1.0,
                    "value_from_config": "economy.price_mult",
                    "when": {
                        "all": [
                            { "config": { "key": "general.enabled" } },
                            { "config": { "key": "general.mode", "equals": "hard" } }
                        ]
                    }
                },
                {
                    "op": "add",
                    "path": "Economy/Item[@id='sword']/@price",
                    "value": 5,
                    "value_from_config": "economy.surcharge",
                    "when": { "config": { "key": "general.enabled" } }
                },
                {
                    "op": "set",
                    "path": "Economy/Item[@id='sword']/@fallback",
                    "value": 99,
                    "value_from_config": "economy.unset_key"
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let base_doc = DataDocument::new(
        DataNode::new("Economy").with_child(
            DataNode::new("Item")
                .with_attr("id", TypedValue::String("sword".to_owned()))
                .with_attr("price", TypedValue::I32(100))
                .with_attr("fallback", TypedValue::I32(1)),
        ),
    );

    let target = VPath::new("Media/Data/Economy.bxml").unwrap();
    let mut opts = SceneCheckOptions::default();
    opts.base_documents.insert(target.clone(), base_doc);

    // 1. Defaults apply with commutative semantics: (base + sum(adds)) * product(muls) = (100 + 10) * 1.5 = 165.
    let rep = check_mods_dir(mods_dir, &opts);
    assert_eq!(
        rep.report.summary.errors, 0,
        "unexpected diags: {:?}",
        rep.report.diagnostics
    );
    let patched = rep.patched_documents.get(&target).unwrap();
    assert_eq!(
        patched.root.children[0].attributes.get("price"),
        Some(&TypedValue::I32(165))
    );
    assert_eq!(
        patched.root.children[0].attributes.get("fallback"),
        Some(&TypedValue::I32(99))
    );

    // 2. User override changes price_mult to 2.0 and disables general.mode = "hard":
    //    multiply is skipped, add (+25) applies -> 125.
    std::fs::write(
        mods_dir.join("_config/cfg_economy.toml"),
        "[general]\nmode = \"normal\"\n[economy]\nprice_mult = 2.0\nsurcharge = 25\n",
    )
    .unwrap();
    let rep2 = check_mods_dir(mods_dir, &opts);
    assert_eq!(
        rep2.report.summary.errors, 0,
        "unexpected diags: {:?}",
        rep2.report.diagnostics
    );
    let patched2 = rep2.patched_documents.get(&target).unwrap();
    assert_eq!(
        patched2.root.children[0].attributes.get("price"),
        Some(&TypedValue::I32(125))
    );

    // 3. Invalid operand type from _config/<mod_id>.toml (string for multiply) emits FX-E201.
    std::fs::write(
        mods_dir.join("_config/cfg_economy.toml"),
        "[general]\nmode = \"hard\"\n[economy]\nprice_mult = \"not_a_number\"\n",
    )
    .unwrap();
    let rep3 = check_mods_dir(mods_dir, &opts);
    assert!(
        rep3.report
            .diagnostics
            .iter()
            .any(|d| d.code == ErrorCode::FxE201),
        "expected FX-E201 on string multiply value_from_config, got: {:?}",
        rep3.report.diagnostics
    );

    // 3b. Type mismatch on `set` (string from config written to I32 attribute) emits FX-E202.
    std::fs::write(
        mods_dir.join("_config/cfg_economy.toml"),
        "[general]\nmode = \"normal\"\n[economy]\nunset_key = \"not_an_int\"\n",
    )
    .unwrap();
    let rep3b = check_mods_dir(mods_dir, &opts);
    assert!(
        rep3b
            .report
            .diagnostics
            .iter()
            .any(|d| d.code == ErrorCode::FxE202),
        "expected FX-E202 on string-to-I32 value_from_config, got: {:?}",
        rep3b.report.diagnostics
    );

    // 4. When all operations in a patch are gated off by `when.config`, `bind_config` yields None.
    let gated_doc = PatchDocument::from_json_value(
        json!({
            "schema_version": 1,
            "target": "Media/Data/Economy.bxml",
            "operations": [
                {
                    "op": "set",
                    "path": "Economy/Item[@id='sword']/@price",
                    "value": 500,
                    "when": { "config": { "key": "general.enabled", "equals": true } }
                }
            ]
        }),
        "cfg_economy",
        None,
    )
    .unwrap();
    let (bound_off, errs_off) =
        gated_doc.bind_config(Some(&json!({"general": {"enabled": false}})));
    assert!(errs_off.is_empty());
    assert!(bound_off.is_none());
}
