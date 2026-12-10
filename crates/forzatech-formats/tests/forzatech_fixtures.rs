//! Expanded ForzaTech realistic community-style fixture integration tests.
//!
//! Covers:
//! - Multi-LOD `.modelbin` (`Grub` v1.1 & v1.2, LE + BE, `Modl`/`Mesh`/`Skel`/`MatI` blobs with `Name`/`Tref` metadata)
//! - `.swatchbin` & `.pb` textures (BC7, BC5, R16G16B16A16F HDR, mip chains)
//! - Realistic RPG/economy `.bxml` trees with round-trip byte parity + iterative `diff_bxml_documents`
//! - Multi-table `.slt` SQLite 3 DBs with composite PKs, partial/expression indexes, views, and TFIT detection
//! - `.zip` extraction (Store + Deflate + path normalization), Forza LZX 21/22 + bit-0 encrypted rejection,
//!   CRC-32 mismatch rejection, and both upfront and streaming-inflate zip-bomb rejection.

#![forbid(unsafe_code)]

use std::io::{Cursor, Read, Write};

use forzatech_formats::archive::{
    build_synthetic_zip, extract_zip_entry, extract_zip_entry_from_file, normalize_zip_entry_path,
    parse_zip_archive, SyntheticZipEntry, DEFAULT_MAX_ZIP_ENTRY_BYTES,
};
use forzatech_formats::bxml::{diff_bxml_documents, BxmlDiffEntry, BxmlDiffKind};
use forzatech_formats::material::{encode_materialbin_grub, parse_materialbin};
use forzatech_formats::modelbin::{parse_modelbin, GrubBundle, GrubBundleBuilder, ModelBinTag};
use forzatech_formats::slt::{inspect_slt_bytes, inspect_slt_file, open_slt_schema, SltInspection};
use forzatech_formats::str_table::{StrEncoding, StrEntry, StrFormatKind, StrTable};
use forzatech_formats::swatchbin::{
    encode_direct_txcb, encode_swatchbin_grub_durango, encode_swatchbin_grub_pc, parse_swatchbin,
    DxgiFormat, SwatchBinSpec, SwatchContainerKind,
};
use forzatech_formats::{
    detect_format, inspect_bytes, AssetFormat, AssetInspection, BxmlDocument, BxmlNode, BxmlValue,
    Endianness, FormatError,
};

fn build_realistic_economy_bxml() -> BxmlDocument {
    let mut root = BxmlNode::new("Economy");
    root.attributes
        .insert("schema_version".into(), BxmlValue::I32(2));
    root.attributes
        .insert("world".into(), BxmlValue::String("albion".into()));

    let mut shop = BxmlNode::new("Shop");
    shop.attributes
        .insert("id".into(), BxmlValue::String("bowerstone".into()));
    shop.attributes
        .insert("region".into(), BxmlValue::String("albion_central".into()));
    shop.attributes
        .insert("tax_rate".into(), BxmlValue::F32(0.05));
    shop.attributes.insert("open".into(), BxmlValue::Bool(true));

    let mut sword = BxmlNode::new("Item");
    sword
        .attributes
        .insert("id".into(), BxmlValue::String("iron_sword".into()));
    sword.attributes.insert("price".into(), BxmlValue::I32(120));
    sword
        .attributes
        .insert("damage".into(), BxmlValue::F32(25.5));
    sword
        .attributes
        .insert("rarity".into(), BxmlValue::String("common".into()));
    sword
        .attributes
        .insert("pivot".into(), BxmlValue::Vec3([0.0, 0.25, 0.0]));
    sword
        .attributes
        .insert("asset_hash".into(), BxmlValue::Hash(0x1122_3344_5566_7788));

    let mut bow = BxmlNode::new("Item");
    bow.attributes
        .insert("id".into(), BxmlValue::String("oak_longbow".into()));
    bow.attributes.insert("price".into(), BxmlValue::I32(240));
    bow.attributes.insert("damage".into(), BxmlValue::F32(38.0));

    let mut dagger = BxmlNode::new("Item");
    dagger
        .attributes
        .insert("id".into(), BxmlValue::String("rusty_dagger".into()));
    dagger.attributes.insert("price".into(), BxmlValue::I32(15));

    shop.children.push(sword);
    shop.children.push(bow);
    shop.children.push(dagger);
    root.children.push(shop);

    let mut morphs = BxmlNode::new("HeroMorphs");
    let mut strength = BxmlNode::new("Morph");
    strength
        .attributes
        .insert("name".into(), BxmlValue::String("strength_bulge".into()));
    strength
        .attributes
        .insert("weight".into(), BxmlValue::F32(0.35));
    let mut will = BxmlNode::new("Morph");
    will.attributes
        .insert("name".into(), BxmlValue::String("will_glow".into()));
    will.attributes
        .insert("weight".into(), BxmlValue::F32(0.10));
    morphs.children.push(strength);
    morphs.children.push(will);
    root.children.push(morphs);

    let mut flags = BxmlNode::new("QuestFlags");
    let mut flag0 = BxmlNode::new("Flag");
    flag0
        .attributes
        .insert("flag_id".into(), BxmlValue::I32(101));
    flag0
        .attributes
        .insert("active".into(), BxmlValue::Bool(false));
    let mut flag1 = BxmlNode::new("Flag");
    flag1
        .attributes
        .insert("flag_id".into(), BxmlValue::I32(102));
    flag1
        .attributes
        .insert("active".into(), BxmlValue::Bool(true));
    flags.children.push(flag0);
    flags.children.push(flag1);
    root.children.push(flags);

    BxmlDocument::new(root)
}

fn build_multi_lod_modelbin(endian: Endianness, minor: u8) -> Vec<u8> {
    let mut builder = GrubBundleBuilder::new_version(endian, 1, minor);
    builder
        .add_blob(
            *b"Modl",
            1,
            minor,
            vec![0x01; 24],
            &[
                (*b"Name", 0, b"ferrari_f40_lod0_2023\0"),
                (*b"Tref", 0, b"Media/Cars/Ferrari_F40/Skeleton.skel\0"),
            ],
        )
        .add_blob(
            *b"Skel",
            1,
            0,
            vec![0x02; 48],
            &[(*b"Name", 0, b"car_chassis_rig\0")],
        )
        .add_blob(
            *b"Mesh",
            2,
            0,
            vec![0x10; 64],
            &[
                (*b"Name", 0, b"body_lod0\0"),
                (*b"Tref", 0, b"Media/Cars/Ferrari_F40/LOD0.mesh\0"),
            ],
        )
        .add_blob(
            *b"Mesh",
            2,
            0,
            vec![0x11; 48],
            &[(*b"Name", 0, b"body_lod1\0")],
        )
        .add_blob(
            *b"Mesh",
            2,
            0,
            vec![0x12; 32],
            &[(*b"Name", 0, b"body_lod2\0")],
        )
        .add_blob(*b"VLay", 1, 0, vec![0x20; 36], &[])
        .add_blob(*b"VerB", 1, 0, vec![0x30; 128], &[])
        .add_blob(*b"IndB", 1, 0, vec![0x40; 64], &[])
        .add_blob(
            *b"MatI",
            1,
            1,
            vec![0x50; 16],
            &[
                (*b"Name", 0, b"car_paint_clearcoat\0"),
                (*b"Tref", 0, b"Media/Materials/PaintClearcoat.materialbin\0"),
            ],
        )
        .add_blob(
            *b"MatI",
            1,
            1,
            vec![0x51; 16],
            &[
                (*b"Name", 0, b"carbon_trim\0"),
                (*b"Tref", 0, b"Media/Materials/CarbonTrim.materialbin\0"),
            ],
        )
        .add_blob(*b"Mrph", 1, 0, vec![0x60; 20], &[])
        .add_blob(*b"Skin", 1, 0, vec![0x70; 24], &[])
        .add_blob(*b"MBuf", 1, 0, vec![0x80; 32], &[]);

    builder.build().expect("build multi-LOD modelbin")
}

#[test]
fn fh5_fm23_multi_lod_modelbin_v1_1_and_v1_2_le_be_with_metadata() {
    for endian in [Endianness::Little, Endianness::Big] {
        for (minor, expect_known) in [(1u8, true), (2u8, false)] {
            let bytes = build_multi_lod_modelbin(endian, minor);
            assert_eq!(
                detect_format(&bytes, Some("ferrari_f40.modelbin")),
                AssetFormat::ModelBin
            );

            let summary = parse_modelbin(&bytes).expect("parse multi-LOD modelbin");
            assert_eq!(summary.header.endian, endian);
            assert_eq!(
                (summary.header.version_major, summary.header.version_minor),
                (1, minor)
            );
            assert_eq!(summary.header.known_version, expect_known);
            assert_eq!(summary.chunks.len(), 13);
            assert_eq!(summary.unknown_tag_count, 0);

            assert_eq!(summary.chunks[0].tag, ModelBinTag::Modl);
            assert_eq!(
                summary.chunks[0].name.as_deref(),
                Some("ferrari_f40_lod0_2023")
            );
            assert_eq!(summary.chunks[0].metadata_tags, vec!["Name", "Tref"]);

            assert_eq!(summary.chunks[2].name.as_deref(), Some("body_lod0"));
            assert_eq!(summary.chunks[3].name.as_deref(), Some("body_lod1"));
            assert_eq!(summary.chunks[4].name.as_deref(), Some("body_lod2"));
            assert_eq!(summary.chunks[8].tag, ModelBinTag::MatI);
            assert_eq!(
                summary.chunks[8].name.as_deref(),
                Some("car_paint_clearcoat")
            );
            assert_eq!(summary.chunks[8].metadata_tags, vec!["Name", "Tref"]);

            let bundle = GrubBundle::parse(&bytes).expect("zero-copy bundle parse");
            let tref = bundle.blobs[8]
                .find_metadata(*b"Tref")
                .expect("MatI Tref metadata");
            assert!(
                tref.data
                    .starts_with(b"Media/Materials/PaintClearcoat.materialbin"),
                "unexpected Tref payload"
            );

            let json = serde_json::to_value(
                inspect_bytes(&bytes, Some("ferrari_f40.modelbin")).expect("inspect_bytes"),
            )
            .expect("serialize ModelBin JSON");
            assert_eq!(json["format"], "model_bin");
        }
    }

    // Also validate realistic Forza materialbin with Name + TRef metadata
    let mat_bytes = encode_materialbin_grub(&[
        (*b"MATI", Some("car_paint_clearcoat"), &[0xAA; 24]),
        (*b"MTPR", Some("clearcoat_brdf_lut"), &[0xBB; 16]),
    ])
    .expect("encode materialbin");
    let mat = parse_materialbin(&mat_bytes).expect("parse materialbin");
    assert_eq!(mat.chunk_count, 2);
    assert_eq!(
        mat.resource_paths,
        vec!["car_paint_clearcoat", "clearcoat_brdf_lut"]
    );
}

#[test]
fn fh5_fm23_swatchbin_and_pb_textures_bc7_bc5_hdr_mip_chains() {
    let guid_albedo = [
        0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF,
        0x01,
    ];
    let bc7_albedo = encode_swatchbin_grub_pc(
        &SwatchBinSpec {
            width: 4096,
            height: 4096,
            depth: 1,
            mip_count: 13,
            array_size: 1,
            dxgi_format: DxgiFormat::Bc7UnormSrgb,
            is_cubemap: false,
            guid: Some(guid_albedo),
        },
        &[0xCC; 1024],
    )
    .expect("encode BC7 albedo");
    let parsed_bc7 = parse_swatchbin(&bc7_albedo, false).expect("parse BC7");
    assert_eq!(parsed_bc7.container_kind, SwatchContainerKind::GrubPcTxch);
    assert_eq!((parsed_bc7.width, parsed_bc7.height), (4096, 4096));
    assert_eq!(parsed_bc7.mip_count, 13);
    assert_eq!(parsed_bc7.dxgi_format, DxgiFormat::Bc7UnormSrgb);
    assert!(parsed_bc7.dxgi_format.is_srgb());
    assert!(parsed_bc7.dxgi_format.is_block_compressed());

    // Durango BC5 normal map with 12-level mip chain
    let bc5_normal = encode_swatchbin_grub_durango(
        &SwatchBinSpec {
            width: 2048,
            height: 2048,
            depth: 1,
            mip_count: 12,
            array_size: 1,
            dxgi_format: DxgiFormat::Bc5Unorm,
            is_cubemap: false,
            guid: Some(guid_albedo),
        },
        &[0x55; 512],
    )
    .expect("encode BC5 normal");
    let parsed_bc5 = parse_swatchbin(&bc5_normal, false).expect("parse BC5");
    assert_eq!(
        parsed_bc5.container_kind,
        SwatchContainerKind::GrubDurangoTxch
    );
    assert_eq!(parsed_bc5.mip_count, 12);
    assert_eq!(parsed_bc5.dxgi_format, DxgiFormat::Bc5Unorm);
    assert!(!parsed_bc5.dxgi_format.is_srgb());
    assert!(parsed_bc5.dxgi_format.is_block_compressed());

    // R16G16B16A16F HDR skybox cubemap (6 array slices, 11 mips)
    let hdr_cube = encode_swatchbin_grub_pc(
        &SwatchBinSpec {
            width: 1024,
            height: 1024,
            depth: 1,
            mip_count: 11,
            array_size: 6,
            dxgi_format: DxgiFormat::R16G16B16A16Float,
            is_cubemap: true,
            guid: Some(guid_albedo),
        },
        &[0x77; 768],
    )
    .expect("encode HDR cubemap");
    let parsed_hdr = parse_swatchbin(&hdr_cube, false).expect("parse HDR cubemap");
    assert!(parsed_hdr.is_cubemap);
    assert_eq!(parsed_hdr.array_size, 6);
    assert_eq!(parsed_hdr.mip_count, 11);
    assert_eq!(parsed_hdr.dxgi_format, DxgiFormat::R16G16B16A16Float);
    assert!(!parsed_hdr.dxgi_format.is_block_compressed());

    // Direct .pb texture container with 10-mip BC7 linear mask
    let pb_bytes = encode_direct_txcb(
        &SwatchBinSpec {
            width: 512,
            height: 512,
            depth: 1,
            mip_count: 10,
            array_size: 1,
            dxgi_format: DxgiFormat::Bc7Unorm,
            is_cubemap: false,
            guid: Some(guid_albedo),
        },
        &[0x88; 256],
    )
    .expect("encode .pb");
    match inspect_bytes(&pb_bytes, Some("Media/Textures/mask.pb")).expect("inspect .pb") {
        AssetInspection::SwatchBin(s) => {
            assert_eq!(s.container_kind, SwatchContainerKind::PbContainer);
            assert_eq!(s.dxgi_format, DxgiFormat::Bc7Unorm);
            assert_eq!(s.mip_count, 10);
        }
        other => panic!("expected SwatchBin for .pb, got {other:?}"),
    }
}

#[test]
fn rpg_economy_bxml_trees_round_trip_and_semantic_diff() {
    let before = build_realistic_economy_bxml();
    let bytes_a = before.to_bytes().expect("encode before");
    let decoded = BxmlDocument::from_bytes(&bytes_a).expect("decode before");
    assert_eq!(decoded, before);
    let bytes_b = decoded.to_bytes().expect("re-encode before");
    assert_eq!(bytes_a, bytes_b, "BXML round-trip must be byte-identical");

    // Empty diff when comparing identical documents
    assert!(diff_bxml_documents(&before, &decoded).is_empty());

    // Construct modified after document
    let mut after = before.clone();
    // 1. Mutate Shop[@id="bowerstone"]/Item[@id="iron_sword"]
    {
        let shop = &mut after.root.children[0];
        let sword = &mut shop.children[0];
        sword.attributes.insert("price".into(), BxmlValue::I32(150));
        sword
            .attributes
            .insert("enchant".into(), BxmlValue::String("fire".into()));
        sword.attributes.remove("rarity");

        // Remove rusty_dagger (index 2)
        shop.children.remove(2);

        // Add silver_greatsword
        let mut gs = BxmlNode::new("Item");
        gs.attributes
            .insert("id".into(), BxmlValue::String("silver_greatsword".into()));
        gs.attributes.insert("price".into(), BxmlValue::I32(650));
        shop.children.push(gs);
    }
    // 2. Mutate HeroMorphs/Morph[@name="strength_bulge"]
    {
        let strength = &mut after.root.children[1].children[0];
        strength
            .attributes
            .insert("weight".into(), BxmlValue::F32(0.85));
    }
    // 3. Mutate QuestFlags/Flag[0] (unkeyed fallback Tag[index])
    {
        let flag0 = &mut after.root.children[2].children[0];
        flag0
            .attributes
            .insert("active".into(), BxmlValue::Bool(true));
    }

    // Verify round-trip parity on after document too
    let after_bytes = after.to_bytes().expect("encode after");
    assert_eq!(
        BxmlDocument::from_bytes(&after_bytes).expect("decode after"),
        after
    );

    let diff_a = diff_bxml_documents(&before, &after);
    let diff_b = diff_bxml_documents(&before, &after);
    assert_eq!(diff_a, diff_b, "diff_bxml_documents must be deterministic");

    assert_eq!(
        diff_a,
        vec![
            BxmlDiffEntry {
                path: r#"Economy/Shop[@id="bowerstone"]/Item[@id="iron_sword"]"#.to_owned(),
                kind: BxmlDiffKind::AddedAttribute,
                attribute: Some("enchant".to_owned()),
                before: None,
                after: Some(BxmlValue::String("fire".to_owned())),
            },
            BxmlDiffEntry {
                path: r#"Economy/Shop[@id="bowerstone"]/Item[@id="iron_sword"]"#.to_owned(),
                kind: BxmlDiffKind::ChangedAttribute,
                attribute: Some("price".to_owned()),
                before: Some(BxmlValue::I32(120)),
                after: Some(BxmlValue::I32(150)),
            },
            BxmlDiffEntry {
                path: r#"Economy/Shop[@id="bowerstone"]/Item[@id="iron_sword"]"#.to_owned(),
                kind: BxmlDiffKind::RemovedAttribute,
                attribute: Some("rarity".to_owned()),
                before: Some(BxmlValue::String("common".to_owned())),
                after: None,
            },
            BxmlDiffEntry {
                path: r#"Economy/Shop[@id="bowerstone"]/Item[@id="rusty_dagger"]"#.to_owned(),
                kind: BxmlDiffKind::RemovedNode,
                attribute: None,
                before: None,
                after: None,
            },
            BxmlDiffEntry {
                path: r#"Economy/Shop[@id="bowerstone"]/Item[@id="silver_greatsword"]"#.to_owned(),
                kind: BxmlDiffKind::AddedNode,
                attribute: None,
                before: None,
                after: None,
            },
            BxmlDiffEntry {
                path: r#"Economy/HeroMorphs[0]/Morph[@name="strength_bulge"]"#.to_owned(),
                kind: BxmlDiffKind::ChangedAttribute,
                attribute: Some("weight".to_owned()),
                before: Some(BxmlValue::F32(0.35)),
                after: Some(BxmlValue::F32(0.85)),
            },
            BxmlDiffEntry {
                path: "Economy/QuestFlags[0]/Flag[0]".to_owned(),
                kind: BxmlDiffKind::ChangedAttribute,
                attribute: Some("active".to_owned()),
                before: Some(BxmlValue::Bool(false)),
                after: Some(BxmlValue::Bool(true)),
            },
        ]
    );

    // JSON round-trip of BxmlDiffEntry vector
    let json = serde_json::to_string(&diff_a).expect("serialize diff");
    let decoded_diff: Vec<BxmlDiffEntry> = serde_json::from_str(&json).expect("deserialize diff");
    assert_eq!(decoded_diff, diff_a);

    // Iterative stack-safety test at depth 2000 (no stack overflow!)
    let mut deep_before = BxmlNode::new("Leaf");
    deep_before
        .attributes
        .insert("val".into(), BxmlValue::I32(1));
    let mut deep_after = BxmlNode::new("Leaf");
    deep_after
        .attributes
        .insert("val".into(), BxmlValue::I32(2));
    for _ in 1..2000 {
        let mut p_b = BxmlNode::new("N");
        p_b.children.push(deep_before);
        deep_before = p_b;

        let mut p_a = BxmlNode::new("N");
        p_a.children.push(deep_after);
        deep_after = p_a;
    }
    let deep_diff = diff_bxml_documents(
        &BxmlDocument::new(deep_before),
        &BxmlDocument::new(deep_after),
    );
    assert_eq!(deep_diff.len(), 1);
    assert_eq!(deep_diff[0].kind, BxmlDiffKind::ChangedAttribute);
    assert_eq!(deep_diff[0].attribute.as_deref(), Some("val"));
    assert!(deep_diff[0].path.ends_with("/Leaf[0]"));
}

#[test]
fn fh5_multi_table_slt_with_indexes_views_and_tfit_detection() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("albion_fh5_gamedb.slt");
    {
        let conn = rusqlite::Connection::open(&db_path).expect("create slt");
        conn.execute_batch(
            r#"
            PRAGMA user_version = 2023;
            PRAGMA application_id = 1179011410;

            CREATE TABLE car_chassis (
                chassis_id INTEGER PRIMARY KEY,
                slug TEXT NOT NULL UNIQUE,
                mass_kg REAL NOT NULL DEFAULT 1200.0,
                drivetrain TEXT NOT NULL
            );
            CREATE INDEX idx_chassis_drivetrain ON car_chassis(drivetrain);
            INSERT INTO car_chassis (chassis_id, slug, mass_kg, drivetrain)
            VALUES (1, 'ferrari_f40', 1100.0, 'RWD'),
                   (2, 'audi_quattro', 1350.0, 'AWD');

            CREATE TABLE economy_vendors (
                vendor_id INTEGER NOT NULL,
                item_id INTEGER NOT NULL,
                stock INTEGER NOT NULL DEFAULT 0,
                price INTEGER NOT NULL,
                slug TEXT NOT NULL,
                PRIMARY KEY (vendor_id, item_id)
            );
            CREATE INDEX idx_vendors_in_stock ON economy_vendors(vendor_id, price) WHERE stock > 0;
            CREATE INDEX idx_vendors_slug_lower ON economy_vendors(LOWER(slug));
            INSERT INTO economy_vendors (vendor_id, item_id, stock, price, slug)
            VALUES (10, 100, 3, 120, 'Iron_Sword'),
                   (10, 101, 0, 500, 'Silver_Sword');

            CREATE VIEW v_in_stock_vendors AS
                SELECT vendor_id, item_id, price FROM economy_vendors WHERE stock > 0;
            "#,
        )
        .expect("seed slt");
    }

    let bytes = std::fs::read(&db_path).expect("read slt");
    for insp in [
        inspect_slt_bytes(&bytes).expect("inspect_slt_bytes"),
        inspect_slt_file(&db_path).expect("inspect_slt_file"),
    ] {
        let schema = match insp {
            SltInspection::Sqlite3(s) => s,
            other => panic!("expected Sqlite3, got {other:?}"),
        };
        assert_eq!(schema.user_version, 2023);
        assert_eq!(schema.application_id, 1_179_011_410);
        // Views are excluded from user tables and never executed under hardened SQLite config.
        assert_eq!(schema.tables.len(), 2);

        let chassis = schema
            .tables
            .iter()
            .find(|t| t.name == "car_chassis")
            .expect("car_chassis");
        assert_eq!(chassis.row_count, Some(2));
        assert_eq!(chassis.primary_keys, vec!["chassis_id"]);
        assert!(chassis
            .indexes
            .iter()
            .any(|i| i.name == "idx_chassis_drivetrain"));

        let vendors = schema
            .tables
            .iter()
            .find(|t| t.name == "economy_vendors")
            .expect("economy_vendors");
        assert_eq!(vendors.row_count, Some(2));
        assert_eq!(vendors.primary_keys, vec!["vendor_id", "item_id"]);
        assert!(vendors
            .indexes
            .iter()
            .any(|i| i.name == "idx_vendors_in_stock" && i.partial));
        assert!(vendors
            .indexes
            .iter()
            .any(|i| i.name == "idx_vendors_slug_lower" && i.columns == vec!["<expr>"]));
    }

    // Encrypted TFIT .slt detection
    let tfit_blob: Vec<u8> = (0u8..=255).cycle().take(1024).collect();
    assert!(matches!(
        inspect_slt_bytes(&tfit_blob).expect("tfit inspect"),
        SltInspection::EncryptedTfit {
            size_bytes: 1024,
            ..
        }
    ));
    assert!(matches!(
        open_slt_schema(&tfit_blob),
        Err(FormatError::EncryptedNoKeys { format: "slt", .. })
    ));
}

#[test]
fn zip_store_deflate_extraction_lzx_rejection_and_zip_bomb_guards() {
    let tmp = tempfile::tempdir().expect("tempdir");

    let economy_doc = build_realistic_economy_bxml();
    let economy_bytes = economy_doc.to_bytes().expect("encode economy bxml");
    let model_bytes = build_multi_lod_modelbin(Endianness::Little, 2);
    let str_bytes = StrTable {
        dialect: StrFormatKind::FstrUtf8,
        version: 1,
        entries: vec![StrEntry {
            key_hash: 0xABCD_1234,
            key: Some("IDS_SHOP_BOWERSTONE".into()),
            value: "Bowerstone Market".into(),
        }],
    }
    .to_bytes(StrEncoding::Utf8)
    .expect("encode FSTR");

    // 1. Real Store + Deflate archive (including Windows backslash entry path)
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut cursor);
        let store_opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        writer
            .start_file("Media/Data/Economy.bxml", store_opts)
            .unwrap();
        writer.write_all(&economy_bytes).unwrap();

        let deflate_opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        writer
            .start_file("Media/Cars/FerrariF40.modelbin", deflate_opts)
            .unwrap();
        writer.write_all(&model_bytes).unwrap();

        writer
            .start_file(r"Media\Loc\en_US.str", deflate_opts)
            .unwrap();
        writer.write_all(&str_bytes).unwrap();
        writer.finish().unwrap();
    }
    let real_zip = cursor.into_inner();
    let real_zip_path = tmp.path().join("fh5_content.zip");
    std::fs::write(&real_zip_path, &real_zip).expect("write real zip");

    assert_eq!(
        normalize_zip_entry_path(r"./\Media\Data\Economy.bxml"),
        "Media/Data/Economy.bxml"
    );

    // Extract via normalized path variants from both bytes and disk file
    for lookup in [
        "Media/Data/Economy.bxml",
        "./Media/Data/Economy.bxml",
        "/Media/Data/Economy.bxml",
        r"Media\Data\Economy.bxml",
    ] {
        let ex_mem =
            extract_zip_entry(&real_zip, lookup, DEFAULT_MAX_ZIP_ENTRY_BYTES).expect("extract mem");
        let ex_file =
            extract_zip_entry_from_file(&real_zip_path, lookup, DEFAULT_MAX_ZIP_ENTRY_BYTES)
                .expect("extract file");
        assert_eq!(ex_mem, economy_bytes);
        assert_eq!(ex_file, economy_bytes);
        assert_eq!(
            BxmlDocument::from_bytes(&ex_mem).expect("parse extracted bxml"),
            economy_doc
        );
    }

    let ex_model = extract_zip_entry_from_file(
        &real_zip_path,
        "Media/Cars/FerrariF40.modelbin",
        DEFAULT_MAX_ZIP_ENTRY_BYTES,
    )
    .expect("extract modelbin");
    assert_eq!(ex_model, model_bytes);

    let ex_str = extract_zip_entry(
        &real_zip,
        "Media/Loc/en_US.str",
        DEFAULT_MAX_ZIP_ENTRY_BYTES,
    )
    .expect("extract backslash str");
    assert_eq!(ex_str, str_bytes);

    // Missing entry error
    let err_missing =
        extract_zip_entry(&real_zip, "Media/Data/DoesNotExist.bxml", 1024 * 1024).unwrap_err();
    assert!(
        matches!(err_missing, FormatError::EntryNotFound { .. }),
        "expected EntryNotFound, got {err_missing:?}"
    );

    // 2. CRC-32 mismatch rejection on corrupt stored payload
    let mut bad_crc_zip = real_zip.clone();
    let needle = b"BXML";
    let pos = bad_crc_zip
        .windows(needle.len())
        .position(|w| w == needle)
        .expect("find BXML payload in stored zip");
    bad_crc_zip[pos + 6] ^= 0xFF; // flip a bit inside stored BXML payload
    let crc_err = extract_zip_entry(
        &bad_crc_zip,
        "Media/Data/Economy.bxml",
        DEFAULT_MAX_ZIP_ENTRY_BYTES,
    )
    .expect_err("corrupt CRC must fail");
    assert!(
        matches!(crc_err, FormatError::CorruptArchive { .. }),
        "expected CorruptArchive on CRC mismatch, got {crc_err:?}"
    );

    // 3. Forza LZX (method 21), Encrypted Forza LZX (method 22), and bit-0 encrypted entries
    let forza_zip = build_synthetic_zip(
        &[
            SyntheticZipEntry {
                name: "Media/Data/Plain.bxml",
                method: 0,
                general_purpose_flags: 0x0800,
                payload: &economy_bytes,
                uncompressed_size: economy_bytes.len() as u64,
                crc32: crc32_ieee(&economy_bytes),
            },
            SyntheticZipEntry {
                name: "Media/Cars/Car.modelbin",
                method: 21,
                general_purpose_flags: 0x0800,
                payload: b"FORZA_LZX21_STREAM",
                uncompressed_size: 4096,
                crc32: 0x1122_3344,
            },
            SyntheticZipEntry {
                name: "Media/Db/Content.slt",
                method: 22,
                general_purpose_flags: 0x0800,
                payload: b"FORZA_LZX22_ENC_STREAM",
                uncompressed_size: 8192,
                crc32: 0x5566_7788,
            },
            SyntheticZipEntry {
                name: "Media/Scripts/Secret.bin",
                method: 8,
                general_purpose_flags: 0x0801,
                payload: b"BIT0_ENC",
                uncompressed_size: 256,
                crc32: 0x99AA_BBCC,
            },
        ],
        "ForzaTech archive",
        false,
    )
    .expect("build forza zip");
    let forza_zip_path = tmp.path().join("forza_lzx.zip");
    std::fs::write(&forza_zip_path, &forza_zip).expect("write forza zip");

    assert_eq!(
        extract_zip_entry(&forza_zip, "Media/Data/Plain.bxml", 1024 * 1024)
            .expect("plain entry in mixed forza zip"),
        economy_bytes
    );

    for (entry, expected_phrase) in [
        ("Media/Cars/Car.modelbin", "Forza LZX (method 21)"),
        ("Media/Db/Content.slt", "Encrypted Forza LZX (method 22)"),
        ("Media/Scripts/Secret.bin", "encrypted storage"),
    ] {
        for err in [
            extract_zip_entry(&forza_zip, entry, 1024).expect_err("mem must reject"),
            extract_zip_entry_from_file(&forza_zip_path, entry, 1024)
                .expect_err("file must reject"),
        ] {
            assert!(
                matches!(err, FormatError::EncryptedNoKeys { format: "zip", .. }),
                "expected EncryptedNoKeys for '{entry}', got {err:?}"
            );
            let msg = err.to_string();
            assert!(
                msg.contains(expected_phrase)
                    && msg.contains("requires runtime post-decryption extraction"),
                "unexpected error message for '{entry}': {msg}"
            );
        }
    }

    // 4a. Zip-bomb rejection (declared uncompressed_size > max_uncompressed_bytes)
    let bomb_payload = vec![0u8; 512 * 1024];
    let mut bomb_cursor = Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut bomb_cursor);
        let deflate_opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        writer.start_file("bomb.bin", deflate_opts).unwrap();
        writer.write_all(&bomb_payload).unwrap();
        writer.finish().unwrap();
    }
    let bomb_zip = bomb_cursor.into_inner();
    let bomb_err = extract_zip_entry(&bomb_zip, "bomb.bin", 64 * 1024)
        .expect_err("declared zip bomb must reject");
    assert!(
        matches!(bomb_err, FormatError::BoundsOverflow { .. }),
        "expected BoundsOverflow on zip bomb, got {bomb_err:?}"
    );

    // 4b. Zip-bomb rejection with FORGED Central Directory header (lying uncompressed_size = 64 < cap = 1024,
    // while actual deflate stream outputs 512 KiB!)
    let mut z_reader = zip::ZipArchive::new(Cursor::new(&bomb_zip)).unwrap();
    let mut raw_deflate = Vec::new();
    z_reader
        .by_index_raw(0)
        .unwrap()
        .read_to_end(&mut raw_deflate)
        .unwrap();
    let forged_bomb_zip = build_synthetic_zip(
        &[SyntheticZipEntry {
            name: "forged_bomb.bin",
            method: 8,
            general_purpose_flags: 0x0800,
            payload: &raw_deflate,
            uncompressed_size: 64, // lies! actual stream is 512 KiB
            crc32: crc32_ieee(&bomb_payload),
        }],
        "",
        false,
    )
    .expect("build forged zip bomb");
    let forged_summary = parse_zip_archive(&forged_bomb_zip).unwrap();
    assert_eq!(forged_summary.entries[0].uncompressed_size, 64);

    let forged_err = extract_zip_entry(&forged_bomb_zip, "forged_bomb.bin", 1024)
        .expect_err("forged header zip bomb must fail during streaming inflate");
    assert!(
        matches!(forged_err, FormatError::BoundsOverflow { .. }),
        "expected BoundsOverflow on streaming forged zip bomb, got {forged_err:?}"
    );
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}
