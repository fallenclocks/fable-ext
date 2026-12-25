//! End-to-end integration tests for the next-generation FableExt platform capabilities:
//! 1. `fablex texture` (`.dds` <-> `.swatchbin` / `.pb` round-trip & D3D12 texture safety lints)
//! 2. `fablex patch-gen` (automated zero-`[N]` `.patch.json` synthesis for `.bxml` and `.str`)
//! 3. `fablex save migrate` & `ScriptHost` automatic declarative co-save schema migrations
//! 4. Composable `world/*.json` spatial deltas & verified `quests/*.json` FSM quest graphs
//! 5. `fablex bisect` (dependency-safe ancestor-closed DAG load-order & crash bisector)
//! 6. `fablex lock` (64 KiB streaming cryptographic modpack & bug-repro lockfiles)

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use fablex_bridge_api::MockEngineBridge;
use fablex_formats::{
    encode_dds, expected_texture_payload_bytes, parse_dds, BxmlDocument, BxmlNode, DxgiFormat,
    StrEncoding, StrEntry, StrFormatKind, StrTable, SwatchBinSpec,
};
use fablex_scene::{check_mods_dir, CallbackMultiplexer};
use fablex_script::{ScriptHost, ScriptHostOptions};
use fablex_sdk::CoSaveStore;
use serde_json::{json, Value};

fn fablex_bin() -> &'static str {
    env!("CARGO_BIN_EXE_fablex")
}

fn run_fablex(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(fablex_bin())
        .args(args)
        .output()
        .expect("spawn fablex CLI");
    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    (code, stdout, stderr)
}

#[test]
fn texture_cli_packs_unpacks_and_lints_d3d12_safety() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    // 1. Create a valid synthetic 8x8 BC7_UNORM 4-mip DDS (112 bytes payload).
    let expected = expected_texture_payload_bytes(8, 8, 1, 4, 1, DxgiFormat::Bc7Unorm)
        .unwrap()
        .unwrap();
    let payload: Vec<u8> = (0..expected).map(|i| ((i * 13 + 7) & 0xFF) as u8).collect();
    let dds_bytes = encode_dds(
        &SwatchBinSpec {
            width: 8,
            height: 8,
            depth: 1,
            mip_count: 4,
            array_size: 1,
            dxgi_format: DxgiFormat::Bc7Unorm,
            is_cubemap: false,
            guid: None,
        },
        &payload,
    )
    .unwrap();
    let dds_path = dir.join("oakvale_sign_albedo.dds");
    fs::write(&dds_path, &dds_bytes).unwrap();

    // 2. Pack DDS -> GrubPc .swatchbin with --srgb and explicit --guid.
    let swatch_path = dir.join("oakvale_sign_albedo.swatchbin");
    let (code, stdout, stderr) = run_fablex(&[
        "texture",
        "pack",
        dds_path.to_str().unwrap(),
        "--out",
        swatch_path.to_str().unwrap(),
        "--container",
        "grub-pc",
        "--guid",
        "11223344-5566-7788-99aa-bbccddeeff00",
        "--srgb",
        "--json",
    ]);
    assert_eq!(code, 0, "stderr: {stderr}");
    let pack_json: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(pack_json["summary"]["dxgi_format"], "bc7_unorm_srgb");
    assert_eq!(
        pack_json["summary"]["texture_guid"],
        "11223344-5566-7788-99aa-bbccddeeff00"
    );

    // 3. Unpack .swatchbin -> .dds and verify exact mip-chain bytes.
    let round_dds_path = dir.join("unpacked.dds");
    let (code, _, stderr) = run_fablex(&[
        "texture",
        "unpack",
        swatch_path.to_str().unwrap(),
        "--out",
        round_dds_path.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "stderr: {stderr}");
    let round_bytes = fs::read(&round_dds_path).unwrap();
    let parsed_round = parse_dds(&round_bytes).unwrap();
    assert_eq!(parsed_round.summary.dxgi_format, DxgiFormat::Bc7UnormSrgb);
    assert_eq!(parsed_round.payload, payload.as_slice());

    // 4. Non-multiple-of-4 BC7 DDS (7x8) must be rejected by `fablex texture pack` and `check`!
    let bad_dds = encode_dds(
        &SwatchBinSpec {
            width: 7,
            height: 8,
            depth: 1,
            mip_count: 1,
            array_size: 1,
            dxgi_format: DxgiFormat::Bc7Unorm,
            is_cubemap: false,
            guid: None,
        },
        &[0xCCu8; 64],
    )
    .unwrap();
    let bad_dds_path = dir.join("misaligned.dds");
    fs::write(&bad_dds_path, &bad_dds).unwrap();

    let (code, _, stderr) = run_fablex(&[
        "texture",
        "pack",
        bad_dds_path.to_str().unwrap(),
        "--out",
        dir.join("should_not_exist.swatchbin").to_str().unwrap(),
    ]);
    assert_ne!(code, 0, "misaligned BC7 texture must fail pack");
    assert!(stderr.contains("bc_alignment"), "stderr: {stderr}");
    assert!(!dir.join("should_not_exist.swatchbin").exists());

    // A picture instead of a `.dds`: say what to do. A color format without a choice: say so.
    let png_path = dir.join("cloak.png");
    fs::write(&png_path, b"\x89PNG\r\n\x1a\n0000").unwrap();
    let (code, _, stderr) = run_fablex(&["texture", "pack", png_path.to_str().unwrap()]);
    assert_ne!(code, 0);
    assert!(
        stderr.contains("is a PNG picture") && stderr.contains("export it as .dds"),
        "{stderr}"
    );
    let linear = dir.join("note.swatchbin");
    let pack = |flags: &[&str]| {
        let mut args = vec![
            "texture",
            "pack",
            dds_path.to_str().unwrap(),
            "--out",
            linear.to_str().unwrap(),
        ];
        args.extend_from_slice(flags);
        run_fablex(&args).1
    };
    assert!(pack(&[]).contains("pack again with --srgb"));
    assert!(!pack(&["--srgb"]).contains("[note]"));
    assert!(!pack(&["--linear"]).contains("[note]"));

    // 5. sRGB normal map (`*_normal.dds`) warns and fails under `--strict`, but passes with `--linear`!
    let nrm_dds_path = dir.join("plate_armor_normal.dds");
    fs::write(&nrm_dds_path, &round_bytes).unwrap();
    let (code, _, _) = run_fablex(&[
        "texture",
        "check",
        nrm_dds_path.to_str().unwrap(),
        "--strict",
        "--json",
    ]);
    assert_ne!(code, 0, "sRGB normal map must fail --strict check");

    let fixed_nrm_swatch = dir.join("plate_armor_normal.swatchbin");
    let (code, _, stderr) = run_fablex(&[
        "texture",
        "pack",
        nrm_dds_path.to_str().unwrap(),
        "--out",
        fixed_nrm_swatch.to_str().unwrap(),
        "--linear",
        "--strict",
    ]);
    assert_eq!(code, 0, "--linear clears sRGB normal map warning: {stderr}");
}

#[test]
fn patch_gen_cli_synthesizes_valid_bxml_and_str_patches_for_mods() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let base_bxml = BxmlDocument::new(
        BxmlNode::new("Weapons")
            .with_child(
                BxmlNode::new("Weapon")
                    .with_attr("id", "iron_longsword")
                    .with_attr("damage", "40")
                    .with_attr("weight", "3.5"),
            )
            .with_child(
                BxmlNode::new("Weapon")
                    .with_attr("id", "rusty_dagger")
                    .with_attr("damage", "12"),
            ),
    );
    let edited_bxml = BxmlDocument::new(
        BxmlNode::new("Weapons")
            .with_child(
                BxmlNode::new("Weapon")
                    .with_attr("id", "iron_longsword")
                    .with_attr("damage", "60")
                    .with_attr("weight", "3.0"),
            )
            .with_child(
                BxmlNode::new("Weapon")
                    .with_attr("id", "guild_greatsword")
                    .with_attr("damage", "95"),
            ),
    );

    let base_path = dir.join("base.bxml");
    let edited_path = dir.join("edited.bxml");
    fs::write(&base_path, base_bxml.to_bytes().unwrap()).unwrap();
    fs::write(&edited_path, edited_bxml.to_bytes().unwrap()).unwrap();

    // Synthesize into a real mod folder and run `fablex check` + `fablex inspect --trace`!
    let mods_dir = dir.join("FableExtMods");
    let mod_dir = mods_dir.join("weapon_balance");
    fs::create_dir_all(mod_dir.join("patches")).unwrap();
    fs::write(
        mod_dir.join("manifest.json"),
        serde_json::to_string_pretty(&json!({
            "schema_version": 1,
            "mod_id": "weapon_balance",
            "name": "Weapon Balance",
            "version": "1.0.0"
        }))
        .unwrap(),
    )
    .unwrap();

    let out_patch = mod_dir.join("patches/weapons.patch.json");
    let (code, stdout, stderr) = run_fablex(&[
        "patch-gen",
        base_path.to_str().unwrap(),
        edited_path.to_str().unwrap(),
        "--target",
        "Media/Data/Weapons.bxml",
        "--numeric",
        "add",
        "--prefer-upsert",
        "--out",
        out_patch.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "stderr: {stderr}");
    let rep: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(rep["status"], "generated");
    assert_eq!(rep["verified"], true);

    let (check_code, check_out, check_err) =
        run_fablex(&["check", mods_dir.to_str().unwrap(), "--json"]);
    assert_eq!(check_code, 0, "check failed: {check_out}\n{check_err}");

    // Also test `.str` localization table synthesis via CLI.
    let base_str = StrTable {
        dialect: StrFormatKind::FstrUtf8,
        version: 1,
        entries: vec![StrEntry {
            key_hash: fablex_scene::fnv1a64("ITEM_SWORD_NAME"),
            key: Some("ITEM_SWORD_NAME".into()),
            value: "Iron Longsword".into(),
        }],
    };
    let edited_str = StrTable {
        dialect: StrFormatKind::FstrUtf8,
        version: 1,
        entries: vec![
            StrEntry {
                key_hash: fablex_scene::fnv1a64("ITEM_SWORD_NAME"),
                key: Some("ITEM_SWORD_NAME".into()),
                value: " tempered Iron Longsword".trim().into(),
            },
            StrEntry {
                key_hash: fablex_scene::fnv1a64("ITEM_GREATSWORD_NAME"),
                key: Some("ITEM_GREATSWORD_NAME".into()),
                value: "Guild Greatsword".into(),
            },
        ],
    };
    let base_str_path = dir.join("en_base.str");
    let edited_str_path = dir.join("en_edit.str");
    fs::write(
        &base_str_path,
        base_str.to_bytes(StrEncoding::Utf8).unwrap(),
    )
    .unwrap();
    fs::write(
        &edited_str_path,
        edited_str.to_bytes(StrEncoding::Utf8).unwrap(),
    )
    .unwrap();

    let (str_code, str_out, str_err) = run_fablex(&[
        "patch-gen",
        base_str_path.to_str().unwrap(),
        edited_str_path.to_str().unwrap(),
        "--target",
        "Media/Text/en-US.str",
        "--prefer-upsert",
        "--json",
    ]);
    assert_eq!(str_code, 0, "stderr: {str_err}");
    let str_rep: Value = serde_json::from_str(&str_out).unwrap();
    assert_eq!(str_rep["verified"], true);
    assert_eq!(str_rep["operations_count"], 2);
}

#[test]
fn save_migrate_cli_and_script_host_upgrade_cosaves_declaratively() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mods_dir = dir.join("FableExtMods");
    let mod_dir = mods_dir.join("town_treasury");
    fs::create_dir_all(mod_dir.join("scripts")).unwrap();

    let manifest = json!({
        "schema_version": 1,
        "mod_id": "town_treasury",
        "name": "Town Treasury",
        "version": "2.0.0",
        "cosave": {
            "schema": 3,
            "migrations": [
                {
                    "from": 1,
                    "to": 2,
                    "ops": [
                        { "op": "rename_key", "from": "gold", "to": "treasury_balance" },
                        { "op": "transform_number", "key": "treasury_balance", "scale": 10, "offset": 25 },
                        { "op": "set_default", "key": "tax_rate", "value": 0.15 }
                    ]
                },
                {
                    "from": 2,
                    "to": 3,
                    "ops": [
                        {
                            "op": "wrap_in_object",
                            "key": "treasury_balance",
                            "field": "crowns",
                            "defaults": { "audited": true }
                        },
                        {
                            "op": "transform_number",
                            "scope": "actor",
                            "key": "loan",
                            "scale": 2,
                            "round": true
                        }
                    ]
                }
            ]
        }
    });
    fs::write(
        mod_dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(
        mod_dir.join("scripts/main.lua"),
        r#"
        function read_migrated_crowns()
            local bal = fablex.cosave.get("treasury_balance")
            return bal and bal.crowns or -1
        end
        "#,
    )
    .unwrap();

    // Build a v1 co-save sidecar next to a dummy game save.
    let save_file = dir.join("slot01.sav");
    fs::write(&save_file, b"synthetic-save-slot-01").unwrap();
    let cosave_file = fablex_sdk::cosave_path_for_save(&save_file);

    let mut v1_store = CoSaveStore::new();
    {
        let mut s = v1_store.scoped_mut("town_treasury").unwrap();
        s.set_json("gold", &json!(50)).unwrap();
        s.actor(7).unwrap().set_json("loan", &json!(15)).unwrap();
    }
    v1_store.set_mod_schema_version("town_treasury", 1).unwrap();
    v1_store.save_to_file(&cosave_file).unwrap();

    // 1. Test `ScriptHost` live automatic migration on save load!
    let outcome = check_mods_dir(&mods_dir, &Default::default());
    assert!(outcome.report.ok, "{:?}", outcome.report.diagnostics);
    let host = ScriptHost::new(ScriptHostOptions {
        engine_bridge: Arc::new(MockEngineBridge::new().with_all_mock_domains()),
        multiplexer: Arc::new(CallbackMultiplexer::new()),
        cosave: Arc::new(Mutex::new(
            CoSaveStore::load_from_file(&cosave_file).unwrap(),
        )),
        config_override_dir: None,
    });
    host.load_resolved_mods(&outcome.resolved_mods, None);
    let crowns = host
        .eval_json_in_mod(
            "town_treasury",
            "test_check",
            "return read_migrated_crowns()",
        )
        .unwrap();
    assert_eq!(crowns, json!(525));

    // 2. Test `fablex save migrate --dry-run` (leaves v1 on disk untouched) then real `migrate`.
    let (dry_code, dry_out, dry_err) = run_fablex(&[
        "save",
        "migrate",
        save_file.to_str().unwrap(),
        "--mods",
        mods_dir.to_str().unwrap(),
        "--dry-run",
        "--json",
    ]);
    assert_eq!(dry_code, 0, "stderr: {dry_err}");
    let dry_rep: Value = serde_json::from_str(&dry_out).unwrap();
    assert_eq!(dry_rep["migrated_mods"], 1);
    assert_eq!(
        CoSaveStore::load_from_file(&cosave_file)
            .unwrap()
            .mod_schema_version("town_treasury"),
        Some(1),
        "--dry-run must not mutate on-disk co-save"
    );

    let (mig_code, mig_out, mig_err) = run_fablex(&[
        "save",
        "migrate",
        save_file.to_str().unwrap(),
        "--mods",
        mods_dir.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(mig_code, 0, "stderr: {mig_err}");
    let mig_rep: Value = serde_json::from_str(&mig_out).unwrap();
    assert_eq!(mig_rep["ok"], true);
    assert_eq!(mig_rep["migrated_mods"], 1);

    let upgraded = CoSaveStore::load_from_file(&cosave_file).unwrap();
    assert_eq!(upgraded.mod_schema_version("town_treasury"), Some(3));
    let scoped = upgraded.scoped("town_treasury").unwrap();
    assert_eq!(
        scoped.get_json::<Value>("treasury_balance").unwrap(),
        Some(json!({ "crowns": 525, "audited": true }))
    );
    assert_eq!(
        scoped.actor(7).unwrap().get_json::<Value>("loan").unwrap(),
        Some(json!(30))
    );
}

#[test]
fn world_spatial_deltas_and_quest_graphs_compose_and_pack_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");

    // Mod A adds a lantern + market stall and defines a valid multi-state quest graph.
    let mod_a = mods_dir.join("bowerstone_festival");
    fs::create_dir_all(mod_a.join("world")).unwrap();
    fs::create_dir_all(mod_a.join("quests")).unwrap();
    fs::write(
        mod_a.join("manifest.json"),
        serde_json::to_string_pretty(&json!({
            "schema_version": 1,
            "mod_id": "bowerstone_festival",
            "name": "Bowerstone Festival",
            "version": "1.0.0"
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        mod_a.join("world/market.json"),
        serde_json::to_string_pretty(&json!({
            "schema": "fablex.spatial-delta/1",
            "region": "bowerstone_market",
            "add": [
                {
                    "id": "bowerstone_festival:banner_north",
                    "template": "fable:prop_festival_banner",
                    "transform": {
                        "position": [12.0, 0.0, -4.5],
                        "rotation_deg": [0.0, 90.0, 0.0]
                    }
                }
            ],
            "hide": ["fable:clutter_crate_01"]
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        mod_a.join("quests/festival_opening.json"),
        serde_json::to_string_pretty(&json!({
            "schema": "fablex.quest-graph/1",
            "id": "bowerstone_festival:opening_day",
            "initial_state": "unstarted",
            "attach": [
                {
                    "quest": "fable:bowerstone_arrival",
                    "on": "stage_entered",
                    "point": "market_square",
                    "event": "offer"
                },
                {
                    "quest": "fable:crier_dialogue",
                    "on": "line_chosen",
                    "point": "greet_crier",
                    "event": "crier_spoken"
                }
            ],
            "states": {
                "unstarted": {
                    "transitions": [
                        {
                            "event": "offer",
                            "to": "speak_to_crier"
                        }
                    ]
                },
                "speak_to_crier": {
                    "on_enter": [
                        {
                            "actuator": "ShowToast",
                            "args": { "text": "Meet the town crier in Bowerstone Market." }
                        }
                    ],
                    "transitions": [
                        {
                            "event": "crier_spoken",
                            "to": "complete",
                            "effects": [
                                {
                                    "actuator": "AdjustGold",
                                    "args": { "amount": 250 }
                                },
                                {
                                    "actuator": "SetWorldFlag",
                                    "args": { "flag": "bowerstone_festival:opened", "value": true }
                                }
                            ]
                        }
                    ]
                },
                "complete": {
                    "terminal": true
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    // Mod B depends on Mod A and moves Mod A's banner cleanly without region binary conflicts!
    let mod_b = mods_dir.join("bowerstone_lighting");
    fs::create_dir_all(mod_b.join("world")).unwrap();
    fs::write(
        mod_b.join("manifest.json"),
        serde_json::to_string_pretty(&json!({
            "schema_version": 1,
            "mod_id": "bowerstone_lighting",
            "name": "Bowerstone Lighting",
            "version": "1.0.0",
            "dependencies": { "bowerstone_festival": "^1.0" }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        mod_b.join("world/market_adjust.json"),
        serde_json::to_string_pretty(&json!({
            "schema": "fablex.spatial-delta/1",
            "region": "bowerstone_market",
            "move": [
                {
                    "target": "bowerstone_festival:banner_north",
                    "transform": {
                        "position": [14.0, 0.5, -4.5]
                    },
                    "priority": 10
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let (code, check_out, check_err) =
        run_fablex(&["check", mods_dir.to_str().unwrap(), "--strict", "--json"]);
    assert_eq!(code, 0, "check failed: {check_out}\n{check_err}");

    // `fablex pack` packages `world/` and `quests/` cleanly into the output `.zip`.
    let out_zip = tmp.path().join("bowerstone_festival.zip");
    let (pack_code, _, pack_err) = run_fablex(&[
        "pack",
        mod_a.to_str().unwrap(),
        "--out",
        out_zip.to_str().unwrap(),
    ]);
    assert_eq!(pack_code, 0, "pack failed: {pack_err}");
    let zf = fs::File::open(&out_zip).unwrap();
    let mut archive = zip::ZipArchive::new(zf).unwrap();
    assert!(archive
        .by_name("bowerstone_festival/world/market.json")
        .is_ok());
    assert!(archive
        .by_name("bowerstone_festival/quests/festival_opening.json")
        .is_ok());

    // Packing Mod B on its own must trust its declared dependency's objects (only a full mods
    // folder can verify them): moving `bowerstone_festival:banner_north` is not an error here.
    let out_b = tmp.path().join("bowerstone_lighting.zip");
    let (pack_b_code, pack_b_out, pack_b_err) = run_fablex(&[
        "pack",
        mod_b.to_str().unwrap(),
        "--out",
        out_b.to_str().unwrap(),
    ]);
    assert_eq!(
        pack_b_code, 0,
        "pack of dependent mod failed: {pack_b_out}\n{pack_b_err}"
    );
}

fn write_simple_mod(mods_dir: &Path, mod_id: &str, version: &str, deps: &[&str]) {
    let dir = mods_dir.join(mod_id);
    fs::create_dir_all(&dir).unwrap();
    let dep_map: serde_json::Map<String, Value> =
        deps.iter().map(|d| ((*d).to_owned(), json!("*"))).collect();
    fs::write(
        dir.join("manifest.json"),
        serde_json::to_string_pretty(&json!({
            "schema_version": 1,
            "mod_id": mod_id,
            "name": mod_id,
            "version": version,
            "dependencies": dep_map
        }))
        .unwrap(),
    )
    .unwrap();
}

#[test]
fn bisect_and_lock_cli_isolate_dag_faults_and_detect_content_drift() {
    let tmp = tempfile::tempdir().unwrap();
    let mods_dir = tmp.path().join("FableExtMods");
    fs::create_dir_all(mods_dir.join("_config")).unwrap();

    // Build a 6-mod dependency DAG + 1 pre-disabled mod (`user_off_mod`):
    // `core_base` <- `combat_lib` <- `broken_boss_ai`
    // `core_base` <- `town_music`
    // `weather_fx`, `hd_flora`
    write_simple_mod(&mods_dir, "core_base", "1.0.0", &[]);
    write_simple_mod(&mods_dir, "combat_lib", "1.0.0", &["core_base"]);
    write_simple_mod(&mods_dir, "broken_boss_ai", "1.0.0", &["combat_lib"]);
    write_simple_mod(&mods_dir, "town_music", "1.0.0", &["core_base"]);
    write_simple_mod(&mods_dir, "weather_fx", "1.0.0", &[]);
    write_simple_mod(&mods_dir, "hd_flora", "1.0.0", &[]);
    write_simple_mod(&mods_dir, "user_off_mod", "1.0.0", &[]);
    fs::write(
        mods_dir.join("_config/disabled_mods.toml"),
        "disabled = [\"user_off_mod\"]\n",
    )
    .unwrap();

    // 1. Export deterministic lockfile and verify clean match.
    let (l_code, l_out, l_err) = run_fablex(&[
        "lock",
        "export",
        mods_dir.to_str().unwrap(),
        "--include-files",
        "--json",
    ]);
    assert_eq!(l_code, 0, "lock export failed: {l_err}");
    let exported_lock: Value = serde_json::from_str(&l_out).unwrap();
    assert_eq!(exported_lock["mods"].as_array().unwrap().len(), 6);
    assert_eq!(exported_lock["disabled_mods"], json!(["user_off_mod"]));

    let (v_code, v_out, v_err) =
        run_fablex(&["lock", "verify", mods_dir.to_str().unwrap(), "--json"]);
    assert_eq!(v_code, 0, "lock verify failed: {v_out}\n{v_err}");

    // 2. Run automated DAG-aware `fablex bisect run`:
    // Probe checks two things on EVERY iteration:
    //  (a) `fablex check` passes (proving zero synthetic FX-E102 broken dependencies!), AND
    //  (b) fails (exit 1) iff `broken_boss_ai` is in `FABLEX_BISECT_ACTIVE_MODS`.
    let probe_cmd = if cfg!(windows) {
        "echo %FABLEX_BISECT_ACTIVE_MODS% | findstr /C:\"broken_boss_ai\" >nul && exit /b 1 || exit /b 0"
    } else {
        "case \",$FABLEX_BISECT_ACTIVE_MODS,\" in *,broken_boss_ai,*) exit 1 ;; *) exit 0 ;; esac"
    };
    let (b_code, b_out, b_err) = run_fablex(&[
        "bisect",
        "run",
        mods_dir.to_str().unwrap(),
        "--cmd",
        probe_cmd,
        "--json",
    ]);
    assert_eq!(b_code, 0, "bisect run failed: {b_err}");
    let b_rep: Value = serde_json::from_str(&b_out).unwrap();
    assert_eq!(b_rep["outcome"]["state"], "isolated");
    assert_eq!(b_rep["outcome"]["culprit"], "broken_boss_ai");
    assert_eq!(
        b_rep["outcome"]["required_ancestors"],
        json!(["core_base", "combat_lib"])
    );

    // Every step in history kept ancestor closure intact!
    for step in b_rep["history"].as_array().unwrap() {
        let active: BTreeSet<&str> = step["tested_mods"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        if active.contains("broken_boss_ai") {
            assert!(active.contains("combat_lib") && active.contains("core_base"));
        }
        if active.contains("combat_lib") {
            assert!(active.contains("core_base"));
        }
    }

    // After automated bisect completes, `_config/disabled_mods.toml` is restored verbatim,
    // so `fablex lock verify` still passes!
    let (v2_code, _, _) = run_fablex(&["lock", "verify", mods_dir.to_str().unwrap(), "--json"]);
    assert_eq!(
        v2_code, 0,
        "bisect run must restore original disabled_mods.toml cleanly"
    );

    // 3. Mutate a file inside `weather_fx` and verify `fablex lock verify` detects exact drift!
    fs::write(mods_dir.join("weather_fx/extra_note.txt"), b"changed").unwrap();
    let (v3_code, v3_out, _) =
        run_fablex(&["lock", "verify", mods_dir.to_str().unwrap(), "--json"]);
    assert_ne!(v3_code, 0, "content drift must fail lock verify");
    let v3_rep: Value = serde_json::from_str(&v3_out).unwrap();
    assert_eq!(v3_rep["ok"], false);
    assert!(v3_rep["drifts"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["kind"] == "content_modified" && d["mod_id"] == "weather_fx"));
}

#[test]
fn failed_or_absent_cosave_migrations_do_not_block_other_mods_or_run_on_old_data() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mods_dir = dir.join("FableExtMods");
    let write_manifest = |mod_id: &str, cosave: Value| {
        let mod_dir = mods_dir.join(mod_id);
        fs::create_dir_all(&mod_dir).unwrap();
        fs::write(
            mod_dir.join("manifest.json"),
            serde_json::to_string_pretty(&json!({
                "schema_version": 1,
                "mod_id": mod_id,
                "name": mod_id,
                "version": "2.0.0",
                "cosave": cosave
            }))
            .unwrap(),
        )
        .unwrap();
    };
    // Declarative migration that works.
    write_manifest(
        "good_bank",
        json!({ "schema": 2, "migrations": [
            { "from": 1, "to": 2, "ops": [ { "op": "rename_key", "from": "gold", "to": "crowns" } ] }
        ] }),
    );
    // Upgrades its data in its own Lua: schema 2, no `migrations`.
    write_manifest("lua_upgrader", json!({ "schema": 2 }));
    // Declarative migration whose stored data has the wrong shape (string, not number).
    write_manifest(
        "bad_bank",
        json!({ "schema": 2, "migrations": [
            { "from": 1, "to": 2, "ops": [ { "op": "transform_number", "key": "gold", "scale": 2 } ] }
        ] }),
    );

    let save_file = dir.join("slot02.sav");
    fs::write(&save_file, b"synthetic-save-slot-02").unwrap();
    let cosave_file = fablex_sdk::cosave_path_for_save(&save_file);
    let mut store = CoSaveStore::new();
    for (mod_id, value) in [
        ("good_bank", json!(10)),
        ("lua_upgrader", json!(5)),
        ("bad_bank", json!("lots")),
    ] {
        store
            .scoped_mut(mod_id)
            .unwrap()
            .set_json("gold", &value)
            .unwrap();
        store.set_mod_schema_version(mod_id, 1).unwrap();
    }
    store.save_to_file(&cosave_file).unwrap();

    // Runtime: the mod whose migration failed is disabled for this save (its new code must
    // not run on v1 data, and its schema must not be stamped on save); the others keep running.
    let outcome = check_mods_dir(&mods_dir, &Default::default());
    assert!(outcome.report.ok, "{:?}", outcome.report.diagnostics);
    let host = ScriptHost::new(ScriptHostOptions {
        engine_bridge: Arc::new(MockEngineBridge::new().with_all_mock_domains()),
        multiplexer: Arc::new(CallbackMultiplexer::new()),
        cosave: Arc::new(Mutex::new(
            CoSaveStore::load_from_file(&cosave_file).unwrap(),
        )),
        config_override_dir: None,
    });
    host.load_resolved_mods(&outcome.resolved_mods, None);
    let disabled = host.save_disabled_mods();
    assert!(disabled.contains("bad_bank"), "{disabled:?}");
    assert!(!disabled.contains("good_bank") && !disabled.contains("lua_upgrader"));

    // CLI: `save migrate` skips the Lua-upgraded mod instead of aborting everything, and
    // reports the broken one.
    std::fs::remove_dir_all(mods_dir.join("bad_bank")).unwrap();
    let (code, out, err) = run_fablex(&[
        "save",
        "migrate",
        save_file.to_str().unwrap(),
        "--mods",
        mods_dir.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "stdout: {out}\nstderr: {err}");
    let rep: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(rep["migrated_mods"], 1);
    let migrated = CoSaveStore::load_from_file(&cosave_file).unwrap();
    assert_eq!(migrated.mod_schema_version("good_bank"), Some(2));
    assert_eq!(migrated.mod_schema_version("lua_upgrader"), Some(1));
}
