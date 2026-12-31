//! End-to-end integration tests for upgraded `fablex inspect` capabilities:
//! - `--entry <ARCHIVE_PATH>` live member inspection in `.zip` archives (`.bxml`, `.modelbin`,
//!   `.swatchbin`, `.materialbin`, `.shaderbin`, `.str`, `.slt`)
//! - `--entry ... --trace --patches <MODS_DIR> --diff --write-preview <OUT_BXML> --json`
//! - `--game-build <VER>` conditional `when.build_gte` gating in `--trace`
//! - Clean error reporting for Forza LZX method 21/22 entries, failed `--write-preview`, and invalid flag combos.

#![forbid(unsafe_code)]

use std::fs;
use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::process::Command;

use fablex_formats::archive::{build_synthetic_zip, SyntheticZipEntry};
use fablex_formats::material::{encode_direct_shader, encode_materialbin_grub, SHDR_MAGIC};
use fablex_formats::modelbin::GrubBundleBuilder;
use fablex_formats::str_table::{StrEncoding, StrEntry, StrFormatKind, StrTable};
use fablex_formats::swatchbin::{encode_swatchbin_grub_pc, DxgiFormat, SwatchBinSpec};
use fablex_formats::{BxmlDocument, BxmlNode, Endianness};
use tempfile::TempDir;

fn make_minimal_sqlite3_slt_bytes() -> Vec<u8> {
    let mut buf = vec![0u8; 4096];
    buf[0..16].copy_from_slice(b"SQLite format 3\0");
    buf[16..18].copy_from_slice(&4096u16.to_be_bytes());
    buf[18..24].copy_from_slice(&[1, 1, 0, 64, 32, 32]);
    buf[28..32].copy_from_slice(&1u32.to_be_bytes());
    buf[56..60].copy_from_slice(&1u32.to_be_bytes()); // UTF-8
    buf[100] = 0x0D; // TableLeaf
    buf[105..107].copy_from_slice(&4096u16.to_be_bytes());
    buf
}

fn fablex_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fablex"))
}

fn make_economy_bxml() -> BxmlDocument {
    let mut sword = BxmlNode::new("Item");
    sword.set_attr("id", "iron_sword");
    sword.set_attr("price", "100");
    sword.set_attr("damage", "25");

    let mut bow = BxmlNode::new("Item");
    bow.set_attr("id", "oak_bow");
    bow.set_attr("price", "180");

    let mut shop = BxmlNode::new("Shop");
    shop.set_attr("id", "bowerstone");
    shop.children.push(sword);
    shop.children.push(bow);

    let mut root = BxmlNode::new("Economy");
    root.children.push(shop);
    BxmlDocument::new(root)
}

fn write_mod(
    mods_dir: &std::path::Path,
    mod_id: &str,
    manifest_extra: serde_json::Value,
    patch_json: serde_json::Value,
) {
    let mod_dir = mods_dir.join(mod_id);
    fs::create_dir_all(mod_dir.join("patches")).expect("mkdir patches");

    let mut manifest = serde_json::json!({
        "schema_version": 1,
        "mod_id": mod_id,
        "name": mod_id,
        "version": "1.0.0",
        "abi_version": "0.3"
    });
    if let (Some(dst), Some(src)) = (manifest.as_object_mut(), manifest_extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    fs::write(
        mod_dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).expect("manifest json"),
    )
    .expect("write manifest");
    fs::write(
        mod_dir.join("patches/patch.patch.json"),
        serde_json::to_string_pretty(&patch_json).expect("patch json"),
    )
    .expect("write patch");
}

#[test]
fn inspect_zip_entry_supports_all_forzatech_formats_in_memory() {
    let tmp = TempDir::new().expect("tempdir");

    let economy_doc = make_economy_bxml();
    let economy_bytes = economy_doc.to_bytes().expect("encode economy");

    let mut mb = GrubBundleBuilder::new_v1_1(Endianness::Little);
    mb.add_blob(
        *b"Modl",
        1,
        1,
        vec![1, 2, 3, 4],
        &[(*b"Name", 0, b"hero_sword\0")],
    );
    let model_bytes = mb.build().expect("modelbin");

    let swatch_bytes = encode_swatchbin_grub_pc(
        &SwatchBinSpec {
            width: 1024,
            height: 1024,
            depth: 1,
            mip_count: 11,
            array_size: 1,
            dxgi_format: DxgiFormat::Bc7UnormSrgb,
            is_cubemap: false,
            guid: None,
        },
        &[0xAA; 64],
    )
    .expect("swatchbin");

    let mat_bytes =
        encode_materialbin_grub(&[(*b"MATI", Some("iron_blade"), &[1, 2, 3, 4])]).expect("mat");
    let shader_bytes = encode_direct_shader(SHDR_MAGIC, 5, 0, &[9; 16]).expect("shader");
    let str_bytes = StrTable {
        dialect: StrFormatKind::FstrUtf8,
        version: 1,
        entries: vec![StrEntry {
            key_hash: 0x1234,
            key: Some("ui.shop".into()),
            value: "Bowerstone".into(),
        }],
    }
    .to_bytes(StrEncoding::Utf8)
    .expect("str");

    let slt_bytes = make_minimal_sqlite3_slt_bytes();
    let tfit_slt_bytes: Vec<u8> = (0u8..=255).cycle().take(128).collect();

    let archive_path = tmp.path().join("game_assets.zip");
    {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut cursor);
            let store = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            let deflate = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);

            w.start_file("data/economy.bxml", store).unwrap();
            w.write_all(&economy_bytes).unwrap();

            w.start_file("models/sword.modelbin", deflate).unwrap();
            w.write_all(&model_bytes).unwrap();

            w.start_file("textures/sword.swatchbin", deflate).unwrap();
            w.write_all(&swatch_bytes).unwrap();

            w.start_file("materials/sword.materialbin", deflate)
                .unwrap();
            w.write_all(&mat_bytes).unwrap();

            w.start_file("shaders/pbr.shaderbin", store).unwrap();
            w.write_all(&shader_bytes).unwrap();

            w.start_file("loc/en_US.str", deflate).unwrap();
            w.write_all(&str_bytes).unwrap();

            w.start_file("db/gamedb.slt", deflate).unwrap();
            w.write_all(&slt_bytes).unwrap();

            w.start_file("db/encrypted.slt", store).unwrap();
            w.write_all(&tfit_slt_bytes).unwrap();

            w.finish().unwrap();
        }
        fs::write(&archive_path, cursor.into_inner()).expect("write archive");
    }

    // Check Economy BXML via normalized path lookup `./data\economy.bxml`
    let bxml_out = Command::new(fablex_exe())
        .args(["inspect"])
        .arg(&archive_path)
        .args(["--entry", r"./data\economy.bxml", "--json"])
        .output()
        .expect("run inspect --entry bxml");
    assert!(
        bxml_out.status.success(),
        "inspect --entry bxml failed: {}",
        String::from_utf8_lossy(&bxml_out.stderr)
    );
    let bxml_json: serde_json::Value =
        serde_json::from_slice(&bxml_out.stdout).expect("pure JSON stdout");
    assert_eq!(bxml_json["format"], "bxml");
    assert_eq!(bxml_json["entry"], "data/economy.bxml");
    assert_eq!(bxml_json["summary"]["root_tag"], "Economy");
    assert_eq!(bxml_json["summary"]["node_count"], 4);

    // Check remaining embedded ForzaTech asset formats inside the zip
    for (entry_path, expected_format) in [
        ("models/sword.modelbin", "model_bin"),
        ("textures/sword.swatchbin", "swatch_bin"),
        ("materials/sword.materialbin", "material_bin"),
        ("shaders/pbr.shaderbin", "shader_bin"),
        ("loc/en_US.str", "str_table"),
        ("db/gamedb.slt", "slt"),
        ("db/encrypted.slt", "slt"),
    ] {
        let out = Command::new(fablex_exe())
            .args(["inspect"])
            .arg(&archive_path)
            .args(["--entry", entry_path, "--json"])
            .output()
            .expect("run inspect --entry");
        assert!(
            out.status.success(),
            "inspect --entry {entry_path} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let parsed: serde_json::Value =
            serde_json::from_slice(&out.stdout).expect("pure JSON stdout");
        assert_eq!(parsed["format"], expected_format, "entry {entry_path}");
    }
}

#[test]
fn inspect_zip_entry_trace_diff_and_write_preview_round_trip() {
    let tmp = TempDir::new().expect("tempdir");
    let economy_doc = make_economy_bxml();
    let economy_bytes = economy_doc.to_bytes().expect("encode economy");

    let archive_path = tmp.path().join("archive.zip");
    {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut cursor);
            let deflate = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            w.start_file("data/economy.bxml", deflate).unwrap();
            w.write_all(&economy_bytes).unwrap();
            w.finish().unwrap();
        }
        fs::write(&archive_path, cursor.into_inner()).expect("write zip");
    }

    let mods_dir = tmp.path().join("mods");
    write_mod(
        &mods_dir,
        "economy_rebalance",
        serde_json::json!({}),
        serde_json::json!({
            "schema_version": 1,
            "target": "data/economy.bxml",
            "operations": [
                {
                    "op": "multiply",
                    "path": "Economy/Shop[@id='bowerstone']/Item[@id='iron_sword']/@price",
                    "value": 1.5
                },
                {
                    "op": "set",
                    "path": "Economy/Shop[@id='bowerstone']/Item[@id='iron_sword']/@enchant",
                    "value": "lightning",
                    "value_type": "string"
                },
                {
                    "op": "append",
                    "path": "Economy/Shop[@id='bowerstone']",
                    "value": {
                        "tag": "Item",
                        "attrs": { "id": "silver_sword", "price": 500 }
                    }
                }
            ]
        }),
    );

    let out_bxml = tmp.path().join("previews/economy_patched.bxml");
    let res = Command::new(fablex_exe())
        .args(["inspect"])
        .arg(&archive_path)
        .args(["--entry", "data/economy.bxml", "--trace", "--patches"])
        .arg(&mods_dir)
        .arg("--diff")
        .arg("--write-preview")
        .arg(&out_bxml)
        .arg("--json")
        .output()
        .expect("run inspect --entry --trace --diff --write-preview --json");

    assert!(
        res.status.success(),
        "inspect preview failed: {}",
        String::from_utf8_lossy(&res.stderr)
    );

    let payload: serde_json::Value =
        serde_json::from_slice(&res.stdout).expect("stdout must be pure JSON");
    assert_eq!(payload["format"], "bxml");
    assert_eq!(payload["entry"], "data/economy.bxml");
    assert_eq!(payload["target"], "data/economy.bxml");
    assert_eq!(
        payload["load_order"],
        serde_json::json!(["economy_rebalance"])
    );

    // Verify provenance chain
    let price_chain = payload["provenance"]["chains"]
        ["Economy/Shop[@id='bowerstone']/Item[@id='iron_sword']/@price"]
        .as_array()
        .expect("price provenance chain");
    assert_eq!(price_chain.len(), 1);
    assert_eq!(price_chain[0]["before"], "100");
    assert_eq!(price_chain[0]["after"], "150");

    // Verify semantic JSON diff entries
    let diff = payload["diff"].as_array().expect("diff array");
    assert_eq!(diff.len(), 3, "unexpected diff: {diff:#?}");
    assert!(diff.iter().any(|d| {
        d["kind"] == "changed_attribute"
            && d["path"] == r#"Economy/Shop[@id="bowerstone"]/Item[@id="iron_sword"]"#
            && d["attribute"] == "price"
            && d["before"]["value"] == 100
            && d["after"]["value"] == 150
    }));
    assert!(diff.iter().any(|d| {
        d["kind"] == "added_attribute"
            && d["path"] == r#"Economy/Shop[@id="bowerstone"]/Item[@id="iron_sword"]"#
            && d["attribute"] == "enchant"
            && d["after"]["value"] == "lightning"
    }));
    assert!(diff.iter().any(|d| {
        d["kind"] == "added_node"
            && d["path"] == r#"Economy/Shop[@id="bowerstone"]/Item[@id="silver_sword"]"#
    }));

    // Verify written preview BXML file parses back identically with patched values
    assert!(out_bxml.is_file(), "preview file must be written");
    let preview_bytes = fs::read(&out_bxml).expect("read preview bxml");
    let preview_doc = BxmlDocument::from_bytes(&preview_bytes).expect("parse preview bxml");
    let json_doc: fablex_scene::DataDocument =
        serde_json::from_value(payload["document"].clone()).expect("deserialize JSON doc");
    let preview_typed =
        fablex_cli::bxml_adapter::bxml_to_data_document(&preview_doc).expect("typed view");
    assert_eq!(preview_typed.root, json_doc.root);

    let shop = &preview_doc.root.children[0];
    let sword = &shop.children[0];
    assert_eq!(sword.attr("price"), Some("150"));
    assert_eq!(sword.attr("enchant"), Some("lightning"));
    assert_eq!(shop.children.len(), 3);
    assert_eq!(shop.children[2].attr("id"), Some("silver_sword"));

    // Also verify human-readable --diff output (- old / + new)
    let human = Command::new(fablex_exe())
        .args(["inspect"])
        .arg(&archive_path)
        .args(["--entry", "data/economy.bxml", "--trace", "--patches"])
        .arg(&mods_dir)
        .arg("--diff")
        .output()
        .expect("run human diff");
    assert!(human.status.success());
    let human_stdout = String::from_utf8_lossy(&human.stdout);
    assert!(human_stdout.contains("Diff (3 change(s)):"));
    assert!(human_stdout
        .contains("- Economy/Shop[@id=\"bowerstone\"]/Item[@id=\"iron_sword\"]/@price = 100"));
    assert!(human_stdout
        .contains("+ Economy/Shop[@id=\"bowerstone\"]/Item[@id=\"iron_sword\"]/@price = 150"));
    assert!(human_stdout.contains("+ Economy/Shop[@id=\"bowerstone\"]/Item[@id=\"silver_sword\"]"));
}

#[test]
fn inspect_trace_game_build_gates_when_build_gte_and_preview_aborts_on_error() {
    let tmp = TempDir::new().expect("tempdir");
    let bxml_path = tmp.path().join("data/economy.bxml");
    fs::create_dir_all(bxml_path.parent().unwrap()).expect("mkdir");
    fs::write(&bxml_path, make_economy_bxml().to_bytes().unwrap()).expect("write bxml");

    let mods_dir = tmp.path().join("mods");
    write_mod(
        &mods_dir,
        "build_gated_mod",
        serde_json::json!({}),
        serde_json::json!({
            "schema_version": 1,
            "target": "data/economy.bxml",
            "operations": [
                {
                    "op": "set",
                    "path": "Economy/Shop[@id='bowerstone']/Item[@id='iron_sword']/@price",
                    "value": 999,
                    "when": { "build_gte": "1.2.0" }
                }
            ]
        }),
    );

    // 1. --game-build 1.1.0 (< 1.2.0) => patch gated out, zero diff!
    let low_build = Command::new(fablex_exe())
        .args(["inspect"])
        .arg(&bxml_path)
        .args(["--trace", "--patches"])
        .arg(&mods_dir)
        .args(["--diff", "--game-build", "1.1.0", "--json"])
        .output()
        .expect("run low build");
    assert!(low_build.status.success());
    let low_json: serde_json::Value = serde_json::from_slice(&low_build.stdout).expect("json");
    assert_eq!(low_json["diff"], serde_json::json!([]));
    assert_eq!(
        low_json["document"]["root"]["children"][0]["children"][0]["attributes"]["price"]["value"],
        100
    );

    // 2. --game-build 1.2.5 (>= 1.2.0) => patch applies!
    let high_build = Command::new(fablex_exe())
        .args(["inspect"])
        .arg(&bxml_path)
        .args(["--trace", "--patches"])
        .arg(&mods_dir)
        .args(["--diff", "--game-build", "1.2.5", "--json"])
        .output()
        .expect("run high build");
    assert!(high_build.status.success());
    let high_json: serde_json::Value = serde_json::from_slice(&high_build.stdout).expect("json");
    assert_eq!(high_json["diff"].as_array().unwrap().len(), 1);
    assert_eq!(
        high_json["document"]["root"]["children"][0]["children"][0]["attributes"]["price"]["value"],
        999
    );

    // 3. Patch error prevents --write-preview from writing any file
    let bad_mods = tmp.path().join("bad_mods");
    write_mod(
        &bad_mods,
        "broken_patch_mod",
        serde_json::json!({}),
        serde_json::json!({
            "schema_version": 1,
            "target": "data/economy.bxml",
            "operations": [
                {
                    "op": "set",
                    "path": "Economy/Shop[@id='missing_shop']/Item[@id='none']/@price",
                    "value": 50
                }
            ]
        }),
    );
    let aborted_preview = tmp.path().join("should_not_exist.bxml");
    let err_run = Command::new(fablex_exe())
        .args(["inspect"])
        .arg(&bxml_path)
        .args(["--trace", "--patches"])
        .arg(&bad_mods)
        .arg("--write-preview")
        .arg(&aborted_preview)
        .output()
        .expect("run failing patch preview");
    assert!(!err_run.status.success());
    assert!(
        !aborted_preview.exists(),
        "--write-preview must not write file when patch trace produces errors"
    );

    // 4. Flags requiring --trace fail cleanly when --trace is omitted
    for flag in ["--diff", "--game-build=1.2.0", "--write-preview=out.bxml"] {
        let res = Command::new(fablex_exe())
            .args(["inspect"])
            .arg(&bxml_path)
            .arg(flag)
            .output()
            .expect("run flag without trace");
        assert!(!res.status.success(), "flag {flag} must require --trace");
    }
}

#[test]
fn inspect_forza_lzx_entries_decode_and_encrypted_entries_fail_cleanly() {
    let tmp = TempDir::new().expect("tempdir");
    let forza_zip = build_synthetic_zip(
        &[
            SyntheticZipEntry {
                name: "data/car.bxml",
                method: 21,
                general_purpose_flags: 0x0800,
                payload: b"LZX21",
                uncompressed_size: 2048,
                crc32: 0x1111_2222,
            },
            SyntheticZipEntry {
                name: "db/content.slt",
                method: 22,
                general_purpose_flags: 0x0800,
                payload: b"LZX22",
                uncompressed_size: 4096,
                crc32: 0x3333_4444,
            },
        ],
        "ForzaTech",
        false,
    )
    .expect("build forza zip");
    let zip_path = tmp.path().join("forza.zip");
    fs::write(&zip_path, &forza_zip).expect("write forza zip");

    // Verify top-level zip inspection still works
    let top = Command::new(fablex_exe())
        .args(["inspect"])
        .arg(&zip_path)
        .arg("--json")
        .output()
        .expect("inspect top-level forza zip");
    assert!(top.status.success());

    // A corrupt method-21 stream and an encrypted method-22 entry fail cleanly.
    for (entry, expected) in [
        ("data/car.bxml", "lzx"),
        ("db/content.slt", "method 22, TransformIT"),
    ] {
        let res = Command::new(fablex_exe())
            .args(["inspect"])
            .arg(&zip_path)
            .args(["--entry", entry])
            .output()
            .expect("inspect forza entry");
        assert!(!res.status.success());
        let stderr = String::from_utf8_lossy(&res.stderr);
        assert!(!stderr.contains("panicked at"), "{stderr}");
        assert!(
            stderr.contains(expected),
            "stderr missing helpful message for {entry}: {stderr}"
        );
    }

    // A valid method-21 entry decodes and inspects like any other .bxml.
    let doc_bytes = BxmlDocument::new(BxmlNode::new("Items").with_attr("id", "lzx"))
        .to_bytes()
        .expect("encode bxml");
    let mut packed = Vec::new();
    let compressed = lzxc::Encoder::new(lzxc::WindowSize::KB128).encode_chunk(&doc_bytes);
    packed.push(0xFF);
    packed.extend_from_slice(&(doc_bytes.len() as u16).to_be_bytes());
    packed.extend_from_slice(&(compressed.len() as u16).to_be_bytes());
    packed.extend_from_slice(&compressed);
    let crc = {
        let mut h = 0xFFFF_FFFFu32;
        for &b in &doc_bytes {
            h ^= u32::from(b);
            for _ in 0..8 {
                h = if h & 1 != 0 {
                    (h >> 1) ^ 0xEDB8_8320
                } else {
                    h >> 1
                };
            }
        }
        !h
    };
    let good_zip = build_synthetic_zip(
        &[SyntheticZipEntry {
            name: "data/items.bxml",
            method: 21,
            general_purpose_flags: 0x0800,
            payload: &packed,
            uncompressed_size: doc_bytes.len() as u64,
            crc32: crc,
        }],
        "ForzaTech",
        false,
    )
    .expect("build lzx zip");
    let good_path = tmp.path().join("lzx_ok.zip");
    fs::write(&good_path, &good_zip).expect("write lzx zip");
    let ok = Command::new(fablex_exe())
        .args(["inspect"])
        .arg(&good_path)
        .args(["--entry", "data/items.bxml", "--json"])
        .output()
        .expect("inspect lzx entry");
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let payload: serde_json::Value = serde_json::from_slice(&ok.stdout).expect("json");
    assert_eq!(payload["summary"]["root_tag"], "Items");
}

#[test]
fn plain_text_xml_is_inspected_patched_and_compared() {
    let tmp = TempDir::new().expect("tempdir");
    let base = "<Shop>\r\n  <!-- weapons -->\r\n  <Item id=\"bow\" price=\"2.50\"/>\r\n</Shop>\r\n";
    let edited = base.replace("2.50", "4");
    let (file, changed) = (tmp.path().join("Shop.xml"), tmp.path().join("Edited.xml"));
    fs::write(&file, base).unwrap();
    fs::write(&changed, &edited).unwrap();
    let mods = tmp.path().join("mods");
    write_mod(
        &mods,
        "shop_mod",
        serde_json::json!({}),
        serde_json::json!({}),
    );
    let run = |args: &[&std::ffi::OsStr]| {
        let out = Command::new(fablex_exe()).args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };

    let patch = mods.join("shop_mod/patches/patch.patch.json");
    run(&[
        "patch-gen".as_ref(),
        file.as_ref(),
        changed.as_ref(),
        "--target=Data/Shop.xml".as_ref(),
        "--out".as_ref(),
        patch.as_ref(),
    ]);

    let shown = run(&["inspect".as_ref(), file.as_ref()]);
    assert!(shown.contains("Format: XML (plain text, "), "{shown}");

    let preview = tmp.path().join("Preview.xml");
    let traced = run(&[
        "inspect".as_ref(),
        file.as_ref(),
        "--trace".as_ref(),
        "--patches".as_ref(),
        mods.as_ref(),
        "--diff".as_ref(),
        "--json".as_ref(),
        "--write-preview".as_ref(),
        preview.as_ref(),
    ]);
    let report: serde_json::Value = serde_json::from_str(&traced).unwrap();
    assert_eq!(report["format"], "xml");
    assert_eq!(report["diff"][0]["after"]["value"], 4);
    assert_eq!(fs::read_to_string(&preview).unwrap(), edited);
}
