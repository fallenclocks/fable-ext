//! Comprehensive integration and adversarial safety test suite for all 7 ForzaTech format families.
//!
//! Covers:
//! - `.modelbin` (`Grub` LE/BE, v1.0/v1.1/bumped 1.4 & 2.0, known + unknown 4CC tags)
//! - `.swatchbin` / `.pb` (PC `TXCB`+`TXCH`, Durango `TXCB` v2, Direct `TXCB`, cyclic param loop guard)
//! - `.materialbin` / `.shaderbin` (`Grub`, `MATL`, `DXBC` with `DXIL`/`SHDR`, direct `SHDR`/`DXIL`)
//! - `.bxml` (shipped ForzaTech layout: round-trip, index widths, depth cap 256, malformed input rejection)
//! - `.str` (`FSTR` UTF-8 & UTF-16LE round-trips + ForzaTech `LSBL`/`LSB2` LE/BE)
//! - `.zip` / `.minizip` (`zip 9.9` real Store/Deflate interop + ForzaTech LZX 21/22 + ZIP64 + `PGZP` v100/v101)
//! - `.slt` / SQLite 3 (real schema/PK/index/row-count inspection, SQL-injection table names, clean TFIT detection)
//! - Full 22-case adversarial & malformed input safety matrix (zero panics!)

#![forbid(unsafe_code)]

use std::io::Write;

use fablex_formats::archive::{
    build_synthetic_minizip, build_synthetic_zip, parse_minizip, parse_zip_archive,
    SyntheticMiniZipEntry, SyntheticZipEntry, ZipCompressionMethod, ZIP64_EOCD_LOCATOR_SIG,
    ZIP64_EOCD_RECORD_SIG, ZIP_CD_HEADER_SIG, ZIP_EOCD_SIG,
};
use fablex_formats::bxml::{BxmlDocument, BxmlNode, MAX_BXML_DEPTH};
use fablex_formats::detect::{
    detect_format, inspect_bytes, inspect_file, AssetFormat, AssetInspection,
};
use fablex_formats::error::FormatError;
use fablex_formats::material::{
    encode_direct_shader, encode_dxbc_container, encode_materialbin_grub,
    encode_standalone_material, parse_materialbin, parse_shaderbin, MaterialContainerKind,
    ShaderContainerKind, DXIL_MAGIC, SHDR_MAGIC,
};
use fablex_formats::modelbin::{parse_modelbin, GrubBundleBuilder, ModelBinTag, GRUB_MAGIC_LE};
use fablex_formats::slt::{
    inspect_slt_bytes, inspect_slt_file, open_slt_schema, SltInspection, SQLITE_MAGIC,
};
use fablex_formats::str_table::{
    encode_lsb2_fixture, encode_named_table, named_table_name, StrEncoding, StrEntry,
    StrFormatKind, StrTable,
};
use fablex_formats::swatchbin::{
    encode_direct_txcb, encode_swatchbin_grub_durango, encode_swatchbin_grub_pc, parse_swatchbin,
    DxgiFormat, SwatchBinSpec, SwatchContainerKind,
};
use fablex_formats::Endianness;

// ---------------------------------------------------------------------------
// 1. .modelbin ('Grub') tests
// ---------------------------------------------------------------------------

#[test]
fn modelbin_le_be_v1_0_v1_1_and_bumped_versions_with_unknown_tags() {
    for endian in [Endianness::Little, Endianness::Big] {
        // v1.0 header
        let mut b10 = GrubBundleBuilder::new_v1_0(endian);
        b10.add_blob(
            *b"Modl",
            1,
            0,
            vec![1, 2, 3, 4],
            &[(*b"Name", 0, b"hero_sword\0")],
        )
        .add_blob(*b"Mesh", 1, 2, vec![5; 16], &[])
        .add_blob(*b"VerB", 1, 0, vec![0xAA; 32], &[])
        .add_blob(*b"IndB", 1, 0, vec![0xBB; 12], &[]);
        let bytes10 = b10.build().expect("v1.0 build");
        assert_eq!(
            detect_format(&bytes10, Some("hero.modelbin")),
            AssetFormat::ModelBin
        );
        let s10 = parse_modelbin(&bytes10).expect("v1.0 parse");
        assert_eq!(s10.header.endian, endian);
        assert_eq!((s10.header.version_major, s10.header.version_minor), (1, 0));
        assert!(s10.header.known_version);
        assert_eq!(s10.chunks.len(), 4);
        assert_eq!(s10.chunks[0].tag, ModelBinTag::Modl);
        assert_eq!(s10.chunks[0].name.as_deref(), Some("hero_sword"));
        assert_eq!(s10.unknown_tag_count, 0);

        // v1.1 header with all 10 known 4CC tags
        let mut b11 = GrubBundleBuilder::new_v1_1(endian);
        for tag in [
            *b"Modl", *b"Skel", *b"Mrph", *b"Skin", *b"Mesh", *b"VLay", *b"VerB", *b"IndB",
            *b"MatI", *b"MBuf",
        ] {
            b11.add_blob(tag, 1, 1, vec![0x42; 8], &[]);
        }
        let bytes11 = b11.build().expect("v1.1 build");
        let s11 = parse_modelbin(&bytes11).expect("v1.1 parse");
        assert!(s11.header.known_version);
        assert_eq!(s11.chunks.len(), 10);
        assert_eq!(s11.unknown_tag_count, 0);
        assert_eq!(s11.chunks[1].tag, ModelBinTag::Skel);
        assert_eq!(s11.chunks[9].tag, ModelBinTag::MBuf);
    }

    // Bumped future versions 1.4 and 2.0 with unknown ASCII and non-ASCII 4CC tags (Matrix #5)
    for (maj, min) in [(1u8, 4u8), (2u8, 0u8)] {
        let mut b = GrubBundleBuilder::new_version(Endianness::Little, maj, min);
        b.add_blob(*b"Modl", 2, 0, vec![1, 2], &[])
            .add_blob(*b"Xyz1", 1, 0, vec![3, 4], &[])
            .add_blob([0x01, 0xFF, b'A', b'B'], 1, 0, vec![5, 6], &[]);
        let bytes = b.build().expect("bumped version build");
        let summary = parse_modelbin(&bytes).expect("bumped version must parse cleanly");
        assert!(!summary.header.known_version);
        assert_eq!(
            (summary.header.version_major, summary.header.version_minor),
            (maj, min)
        );
        assert_eq!(summary.unknown_tag_count, 2);
        assert_eq!(summary.chunks[1].tag, ModelBinTag::Unknown(*b"Xyz1"));
        assert_eq!(summary.chunks[1].tag_str, "Xyz1");
        assert_eq!(
            summary.chunks[2].tag,
            ModelBinTag::Unknown([0x01, 0xFF, b'A', b'B'])
        );
        assert_eq!(summary.chunks[2].tag_str, "0x01ff4142");
    }
}

// ---------------------------------------------------------------------------
// 2. .swatchbin / .pb tests
// ---------------------------------------------------------------------------

#[test]
fn swatchbin_pc_durango_direct_and_pb_roundtrips() {
    let guid = [
        0x78, 0x56, 0x34, 0x12, 0xBC, 0x9A, 0xF0, 0xDE, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77,
        0x88,
    ];
    let pc_spec = SwatchBinSpec {
        width: 2048,
        height: 1024,
        depth: 1,
        mip_count: 11,
        array_size: 6,
        dxgi_format: DxgiFormat::Bc7UnormSrgb,
        is_cubemap: true,
        guid: Some(guid),
    };
    let pc_bytes = encode_swatchbin_grub_pc(&pc_spec, &[0xCC; 256]).expect("encode PC swatchbin");
    assert_eq!(
        detect_format(&pc_bytes, Some("Media/Tex/albion_sky.swatchbin")),
        AssetFormat::SwatchBin
    );
    let pc = parse_swatchbin(&pc_bytes, false).expect("parse PC swatchbin");
    assert_eq!(pc.container_kind, SwatchContainerKind::GrubPcTxch);
    assert_eq!((pc.width, pc.height, pc.depth), (2048, 1024, 1));
    assert_eq!((pc.mip_count, pc.array_size), (11, 6));
    assert_eq!(pc.dxgi_format, DxgiFormat::Bc7UnormSrgb);
    assert!(pc.is_cubemap);
    assert_eq!(
        pc.texture_guid.as_deref(),
        Some("12345678-9abc-def0-1122-334455667788")
    );
    assert_eq!(pc.payload_size, 256);

    // The header as the game's own textures have it: the encoding and the size of the largest
    // mip of each slice, then a node with the place of every mip and the size of the one after.
    let small = SwatchBinSpec {
        width: 8,
        height: 8,
        mip_count: 2,
        array_size: 1,
        is_cubemap: false,
        ..pc_spec
    };
    let small = encode_swatchbin_grub_pc(&small, &[0u8; 80]).unwrap();
    let bundle = fablex_formats::modelbin::GrubBundle::parse(&small).unwrap();
    let header = bundle.blobs[0].find_metadata(*b"TXCH").unwrap().data;
    let words = |from: usize| -> Vec<i32> {
        header[from..]
            .chunks(4)
            .map(|w| i32::from_le_bytes(w.try_into().unwrap()))
            .collect()
    };
    assert_eq!(words(0)[..2], [56, 80]);
    assert_eq!(words(56), [64, 68, 9, 76, -1, 64, 0, 92, 16, 64, -1]);

    // Durango TXCH v2
    let dur_spec = SwatchBinSpec {
        width: 512,
        height: 512,
        depth: 1,
        mip_count: 10,
        array_size: 1,
        dxgi_format: DxgiFormat::Bc6hUf16,
        is_cubemap: false,
        guid: Some(guid),
    };
    let dur_bytes =
        encode_swatchbin_grub_durango(&dur_spec, &[0x11; 128]).expect("encode Durango swatchbin");
    let dur = parse_swatchbin(&dur_bytes, false).expect("parse Durango swatchbin");
    assert_eq!(dur.container_kind, SwatchContainerKind::GrubDurangoTxch);
    assert_eq!(dur.dxgi_format, DxgiFormat::Bc6hUf16);
    assert_eq!(dur.txcb_version_major, 2);

    // Direct TXCB & .pb variant with HDR format and unknown DXGI 9999 (Matrix #7)
    let pb_spec = SwatchBinSpec {
        width: 1024,
        height: 1024,
        depth: 1,
        mip_count: 1,
        array_size: 1,
        dxgi_format: DxgiFormat::R16G16B16A16Float,
        is_cubemap: false,
        guid: None,
    };
    let pb_bytes = encode_direct_txcb(&pb_spec, &[0x22; 64]).expect("encode direct TXCB");
    assert_eq!(
        detect_format(&pb_bytes, Some("hero.pb")),
        AssetFormat::SwatchBin
    );
    let pb_insp = inspect_bytes(&pb_bytes, Some("hero.pb")).expect("inspect .pb");
    match pb_insp {
        AssetInspection::SwatchBin(s) => {
            assert_eq!(s.container_kind, SwatchContainerKind::PbContainer);
            assert_eq!(s.dxgi_format, DxgiFormat::R16G16B16A16Float);
        }
        other => panic!("expected SwatchBin, got {other:?}"),
    }

    let unk_spec = SwatchBinSpec {
        dxgi_format: DxgiFormat::Unknown(9999),
        ..pb_spec
    };
    let unk_bytes = encode_direct_txcb(&unk_spec, &[0u8; 16]).expect("encode unknown DXGI");
    let unk = parse_swatchbin(&unk_bytes, false).expect("unknown DXGI must parse");
    assert_eq!(unk.dxgi_format, DxgiFormat::Unknown(9999));
}

#[test]
fn swatchbin_cyclic_txch_param_offset_terminates_cleanly() {
    // Matrix #6: self-looping PC TXCH param node (offset1 == 52, next == 52)
    let mut txch = Vec::with_capacity(60);
    txch.extend_from_slice(&52i32.to_le_bytes()); // offset1 -> node at 52
    txch.extend_from_slice(&(-1i32).to_le_bytes());
    txch.extend_from_slice(&[0u8; 16]); // guid
    txch.extend_from_slice(&256u32.to_le_bytes()); // width
    txch.extend_from_slice(&256u32.to_le_bytes()); // height
    txch.extend_from_slice(&1u32.to_le_bytes()); // depth
    txch.extend_from_slice(&1u16.to_le_bytes()); // num_slices
    txch.push(1); // mip_levels
    txch.push(0); // flags
    txch.extend_from_slice(&0u32.to_le_bytes()); // transcoding
    txch.extend_from_slice(&0u32.to_le_bytes()); // cp2
    txch.extend_from_slice(&0u32.to_le_bytes()); // cp
                                                 // Cyclic node at 52: its value is the width at 24, the next node is itself
    txch.extend_from_slice(&24i32.to_le_bytes());
    txch.extend_from_slice(&52i32.to_le_bytes());

    let mut b = GrubBundleBuilder::new_v1_1(Endianness::Little);
    b.add_blob(*b"TXCB", 0, 0, vec![0; 16], &[(*b"TXCH", 0, &txch)]);
    let bytes = b.build().expect("cyclic bundle build");

    let err = parse_swatchbin(&bytes, false).expect_err("cyclic TXCH must fail cleanly");
    assert!(
        matches!(err, FormatError::CorruptArchive { .. }),
        "expected CorruptArchive on cyclic TXCH, got {err:?}"
    );
}

// ---------------------------------------------------------------------------
// 3. .materialbin / .shaderbin tests
// ---------------------------------------------------------------------------

#[test]
fn materialbin_and_shaderbin_formats() {
    // Grub materialbin
    let mat_bytes = encode_materialbin_grub(&[
        (*b"MATI", Some("albion_steel_mat"), &[1, 2, 3, 4]),
        (*b"MTPR", Some("pbr_params"), &[5, 6, 7, 8]),
    ])
    .expect("encode materialbin grub");
    assert_eq!(
        detect_format(&mat_bytes, Some("steel.materialbin")),
        AssetFormat::MaterialBin
    );
    let mat = parse_materialbin(&mat_bytes).expect("parse materialbin grub");
    assert_eq!(mat.container_kind, MaterialContainerKind::GrubBundle);
    assert_eq!(mat.chunk_count, 2);
    assert_eq!(mat.resource_paths, vec!["albion_steel_mat", "pbr_params"]);

    // Standalone MATL
    let matl_bytes =
        encode_standalone_material(1, 2, &[(*b"MATI", &[0xAA; 12]), (*b"MTPR", &[0xBB; 4])])
            .expect("encode standalone MATL");
    assert_eq!(detect_format(&matl_bytes, None), AssetFormat::MaterialBin);
    let matl = parse_materialbin(&matl_bytes).expect("parse standalone MATL");
    assert_eq!(matl.container_kind, MaterialContainerKind::StandaloneMatl);
    assert_eq!((matl.version_major, matl.version_minor), (1, 2));
    assert_eq!(matl.chunk_count, 2);

    // DXBC shader container with DXIL + SHEX chunks
    let dxbc_bytes = encode_dxbc_container(&[
        (*b"RDEF", &[0u8; 16]),
        (*b"DXIL", &[0xDE, 0xAD, 0xBE, 0xEF]),
        (*b"SHEX", &[0x01, 0x02]),
    ])
    .expect("encode DXBC");
    assert_eq!(detect_format(&dxbc_bytes, None), AssetFormat::ShaderBin);
    let sh = parse_shaderbin(&dxbc_bytes).expect("parse DXBC");
    assert_eq!(sh.container_kind, ShaderContainerKind::Dxbc);
    assert_eq!(sh.chunk_count, 3);
    assert!(sh.has_dxil);
    assert!(sh.has_dxbc_bytecode);
    assert!(sh.digest_hex.is_some());

    // Direct SHDR & DXIL
    let shdr_bytes = encode_direct_shader(SHDR_MAGIC, 5, 0, &[9; 24]).expect("encode direct SHDR");
    let shdr = parse_shaderbin(&shdr_bytes).expect("parse direct SHDR");
    assert_eq!(shdr.container_kind, ShaderContainerKind::DirectShdr);
    assert!(shdr.has_dxbc_bytecode && !shdr.has_dxil);

    let dxil_bytes = encode_direct_shader(DXIL_MAGIC, 6, 6, &[7; 20]).expect("encode direct DXIL");
    let dxil = parse_shaderbin(&dxil_bytes).expect("parse direct DXIL");
    assert_eq!(dxil.container_kind, ShaderContainerKind::DirectDxil);
    assert!(dxil.has_dxil && !dxil.has_dxbc_bytecode);

    // Grub-wrapped DXBC shaderbin
    let mut gb = GrubBundleBuilder::new_v1_1(Endianness::Little);
    gb.add_blob(*b"DXBC", 1, 0, dxbc_bytes, &[]);
    let gsh_bytes = gb.build().expect("grub shader build");
    assert_eq!(detect_format(&gsh_bytes, None), AssetFormat::ShaderBin);
    let gsh = parse_shaderbin(&gsh_bytes).expect("parse grub shader");
    assert_eq!(gsh.container_kind, ShaderContainerKind::GrubBundle);
    assert!(gsh.has_dxil && gsh.has_dxbc_bytecode);
}

// ---------------------------------------------------------------------------
// 4. .bxml (ForzaTech binary XML) round-trip, layout, depth and adversarial tests
// ---------------------------------------------------------------------------

/// Hand-assembles a raw BXML header + string table in the shipped layout.
fn raw_bxml_header(version: u8, strings: &[&str]) -> Vec<u8> {
    let mut table = Vec::new();
    for s in strings {
        table.extend_from_slice(&(s.len() as i16).to_le_bytes());
        table.extend_from_slice(s.as_bytes());
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"BXML");
    out.push(version);
    out.extend_from_slice(&(strings.len() as i32).to_le_bytes());
    out.extend_from_slice(&(table.len() as i32).to_le_bytes());
    out.extend_from_slice(&table);
    out.push(1); // root flag
    out
}

#[test]
fn bxml_round_trip_is_deterministic_and_lossless() {
    let root = BxmlNode::new("Items")
        .with_attr("schema", "albion_⚔️_日本語")
        .with_attr("neg_zero", "-0.0")
        .with_child(
            BxmlNode::new("Weapon")
                .with_attr("id", "sword_iron")
                .with_attr("base_damage", "-42")
                .with_attr("two_handed", "true")
                .with_child(BxmlNode::new("EmptyTag")),
        );

    let doc = BxmlDocument::new(root);
    let bytes_a = doc.to_bytes().expect("bxml encode A");
    let bytes_b = doc.to_bytes().expect("bxml encode B");
    assert_eq!(bytes_a, bytes_b, "BXML encoding must be deterministic");
    assert_eq!(&bytes_a[..4], b"BXML");
    assert_eq!(bytes_a[4], 2, "default version byte is 2");

    assert_eq!(
        detect_format(&bytes_a, Some("Items.bxml")),
        AssetFormat::Bxml
    );
    let decoded = BxmlDocument::from_bytes(&bytes_a).expect("bxml decode");
    assert_eq!(decoded, doc);
    assert_eq!(decoded.root.attr("neg_zero"), Some("-0.0"));
    // Attribute order is file order, not sorted.
    let names: Vec<&str> = decoded
        .root
        .attributes
        .iter()
        .map(|a| a.name.as_str())
        .collect();
    assert_eq!(names, ["schema", "neg_zero"]);
    // Re-encoding a decoded document reuses its string order: byte-identical.
    assert_eq!(decoded.to_bytes().unwrap(), bytes_a);

    let summary = decoded.summary(bytes_a.len());
    assert_eq!(summary.root_tag, "Items");
    assert_eq!(summary.node_count, 3);
    assert_eq!(summary.max_depth, 3);
    assert_eq!(summary.version, 2);
}

#[test]
fn bxml_decodes_hand_assembled_shipped_layout_byte_for_byte() {
    // <Root a="1"><Child/></Root> with strings [Root, a, 1, Child] (u8 indices).
    let mut raw = raw_bxml_header(2, &["Root", "a", "1", "Child"]);
    raw.extend_from_slice(&[0x07, 0, 1, 1, 2]); // IsNode|HasAttrs|HasChildren, name, 1 attr a=1
    raw.extend_from_slice(&1i16.to_le_bytes()); // 1 child
    raw.extend_from_slice(&[0x01, 3]); // Child: IsNode only

    let doc = BxmlDocument::from_bytes(&raw).expect("decode shipped layout");
    assert_eq!(doc.version, 2);
    assert_eq!(doc.root_flag, 1);
    assert_eq!(doc.root.tag, "Root");
    assert_eq!(doc.root.attr("a"), Some("1"));
    assert_eq!(doc.root.children.len(), 1);
    assert_eq!(doc.root.children[0].tag, "Child");
    assert_eq!(
        doc.to_bytes().unwrap(),
        raw,
        "re-encode must match source bytes"
    );

    // Version 1 is accepted; version 3 is not.
    let mut v1 = raw.clone();
    v1[4] = 1;
    assert_eq!(BxmlDocument::from_bytes(&v1).unwrap().version, 1);
    let mut v3 = raw.clone();
    v3[4] = 3;
    assert!(matches!(
        BxmlDocument::from_bytes(&v3),
        Err(FormatError::UnsupportedVersion { .. })
    ));

    // Zero padding after the root is tolerated; anything else is not.
    let mut padded = raw.clone();
    padded.extend_from_slice(&[0, 0, 0, 0]);
    assert!(BxmlDocument::from_bytes(&padded).is_ok());
    let mut trailing = raw;
    trailing.push(0x99);
    assert!(matches!(
        BxmlDocument::from_bytes(&trailing),
        Err(FormatError::CorruptArchive { .. })
    ));
}

#[test]
fn bxml_index_width_grows_with_string_count() {
    // 300 distinct values forces u16 string indices.
    let mut root = BxmlNode::new("Root");
    for i in 0..300 {
        root.children
            .push(BxmlNode::new("E").with_attr("v", format!("value_{i}")));
    }
    let doc = BxmlDocument::new(root);
    let bytes = doc.to_bytes().unwrap();
    let decoded = BxmlDocument::from_bytes(&bytes).unwrap();
    assert_eq!(decoded, doc);
    assert!(decoded.summary(bytes.len()).string_count > 255);

    // 70,000 distinct strings forces u32 indices.
    let mut wide = BxmlNode::new("Root");
    for chunk in 0..((70_000 / 255) + 1) {
        let mut child = BxmlNode::new("E");
        for i in 0..255 {
            child.set_attr(format!("k{i}"), format!("{chunk}_{i}"));
        }
        wide.children.push(child);
    }
    let doc = BxmlDocument::new(wide);
    let bytes = doc.to_bytes().unwrap();
    assert_eq!(BxmlDocument::from_bytes(&bytes).unwrap(), doc);
}

#[test]
fn bxml_writer_enforces_format_limits() {
    let mut too_many_attrs = BxmlNode::new("Root");
    for i in 0..256 {
        too_many_attrs.set_attr(format!("a{i}"), "x");
    }
    assert!(matches!(
        BxmlDocument::new(too_many_attrs).to_bytes(),
        Err(FormatError::BoundsOverflow { .. })
    ));

    let mut dup = BxmlNode::new("Root");
    dup.attributes
        .push(fablex_formats::BxmlAttribute::new("k", "1"));
    dup.attributes
        .push(fablex_formats::BxmlAttribute::new("k", "2"));
    assert!(matches!(
        BxmlDocument::new(dup).to_bytes(),
        Err(FormatError::CorruptArchive { .. })
    ));

    let long = "x".repeat(40_000);
    assert!(matches!(
        BxmlDocument::new(BxmlNode::new(long)).to_bytes(),
        Err(FormatError::BoundsOverflow { .. })
    ));
}

#[test]
fn bxml_depth_limit_256_allowed_and_300_rejected_without_stack_overflow() {
    let mut node256 = BxmlNode::new("Leaf");
    for _ in 1..MAX_BXML_DEPTH {
        node256 = BxmlNode::new("N").with_child(node256);
    }
    let doc256 = BxmlDocument::new(node256);
    let bytes256 = doc256.to_bytes().expect("depth 256 must encode");
    let decoded256 = BxmlDocument::from_bytes(&bytes256).expect("depth 256 must decode");
    assert_eq!(decoded256.summary(bytes256.len()).max_depth, MAX_BXML_DEPTH);

    let mut node257 = BxmlNode::new("TooDeep");
    for _ in 0..MAX_BXML_DEPTH {
        node257 = BxmlNode::new("N").with_child(node257);
    }
    assert!(matches!(
        BxmlDocument::new(node257).to_bytes(),
        Err(FormatError::DepthLimitExceeded {
            depth: 257,
            max_depth: 256,
            ..
        })
    ));

    let mut raw = raw_bxml_header(2, &["N"]);
    for level in 0..300usize {
        if level + 1 < 300 {
            raw.extend_from_slice(&[0x05, 0]);
            raw.extend_from_slice(&1i16.to_le_bytes());
        } else {
            raw.extend_from_slice(&[0x01, 0]);
        }
    }
    let err = BxmlDocument::from_bytes(&raw).expect_err("depth 300 must fail");
    assert!(matches!(
        err,
        FormatError::DepthLimitExceeded {
            depth: 257,
            max_depth: 256,
            ..
        }
    ));
}

#[test]
fn bxml_rejects_malformed_inputs() {
    // Declared string table larger than its strings (slack byte).
    let mut slack = Vec::new();
    slack.extend_from_slice(b"BXML");
    slack.push(2);
    slack.extend_from_slice(&1i32.to_le_bytes());
    slack.extend_from_slice(&4i32.to_le_bytes()); // 3 bytes of string + 1 slack
    slack.extend_from_slice(&1i16.to_le_bytes());
    slack.push(b'R');
    slack.push(0);
    slack.extend_from_slice(&[1, 0x01, 0]);
    assert!(matches!(
        BxmlDocument::from_bytes(&slack),
        Err(FormatError::CorruptArchive { .. })
    ));

    // Negative counts.
    let mut neg = Vec::new();
    neg.extend_from_slice(b"BXML");
    neg.push(2);
    neg.extend_from_slice(&(-1i32).to_le_bytes());
    neg.extend_from_slice(&0i32.to_le_bytes());
    assert!(matches!(
        BxmlDocument::from_bytes(&neg),
        Err(FormatError::BoundsOverflow { .. })
    ));

    // Duplicate attribute names on one node.
    let mut dup = raw_bxml_header(2, &["K", "v"]);
    dup.extend_from_slice(&[0x03, 0, 2, 0, 1, 0, 1]);
    assert!(matches!(
        BxmlDocument::from_bytes(&dup),
        Err(FormatError::CorruptArchive { .. })
    ));

    // Out-of-range string index for the name, an attribute name and an attribute value.
    for bad in [
        vec![0x01u8, 9],
        vec![0x03, 0, 1, 9, 0],
        vec![0x03, 0, 1, 0, 9],
    ] {
        let mut raw = raw_bxml_header(2, &["R", "k"]);
        raw.extend_from_slice(&bad);
        assert!(matches!(
            BxmlDocument::from_bytes(&raw),
            Err(FormatError::BoundsOverflow { .. })
        ));
    }

    // Invalid UTF-8 in the string table.
    let mut bad_utf8 = Vec::new();
    bad_utf8.extend_from_slice(b"BXML");
    bad_utf8.push(2);
    bad_utf8.extend_from_slice(&1i32.to_le_bytes());
    bad_utf8.extend_from_slice(&3i32.to_le_bytes());
    bad_utf8.extend_from_slice(&1i16.to_le_bytes());
    bad_utf8.push(0xFF);
    bad_utf8.extend_from_slice(&[1, 0x01, 0]);
    assert!(matches!(
        BxmlDocument::from_bytes(&bad_utf8),
        Err(FormatError::InvalidUtf8 { .. })
    ));

    // Wrong magic.
    assert!(matches!(
        BxmlDocument::from_bytes(b"XMLB\x02"),
        Err(FormatError::InvalidMagic { .. })
    ));
}

#[test]
fn bxml_preserves_unknown_flag_bits() {
    let mut raw = raw_bxml_header(2, &["R"]);
    raw.extend_from_slice(&[0x81, 0]); // IsNode + unknown high bit
    let doc = BxmlDocument::from_bytes(&raw).unwrap();
    assert_eq!(doc.root.extra_flags, 0x80);
    assert_eq!(doc.to_bytes().unwrap(), raw);
}

// ---------------------------------------------------------------------------
// 5. .str string table tests (FSTR UTF-8/UTF-16LE & ForzaTech LSBL/LSB2)
// ---------------------------------------------------------------------------

#[test]
fn str_table_fstr_utf8_utf16le_and_forza_lsb2() {
    let table = StrTable {
        dialect: StrFormatKind::FstrUtf8,
        version: 1,
        entries: vec![
            StrEntry {
                key_hash: 0x1122_3344_5566_7788,
                key: Some("ui.menu.play".into()),
                value: "Enter Albion ⚔️".into(),
            },
            StrEntry {
                key_hash: 0x99AA_BBCC_DDEE_FF00,
                key: Some("ui.menu.quit".into()),
                value: "終了".into(),
            },
        ],
    };

    for (enc, expected_fmt) in [
        (StrEncoding::Utf8, StrFormatKind::FstrUtf8),
        (StrEncoding::Utf16Le, StrFormatKind::FstrUtf16Le),
    ] {
        let bytes = table.to_bytes(enc).expect("FSTR encode");
        assert_eq!(
            detect_format(&bytes, Some("en_US.str")),
            AssetFormat::StrTable
        );
        let parsed = StrTable::from_bytes(&bytes).expect("FSTR decode");
        assert_eq!(parsed.dialect, expected_fmt);
        assert_eq!(parsed.entries, table.entries);
    }

    // The table of Forza Horizon 6: written and read back byte for byte.
    let named: Vec<StrEntry> = [(0x9000_0001, "IDS_YES", "Oui"), (7, "IDS_NO", "")]
        .map(|(key_hash, key, value)| StrEntry {
            key_hash,
            key: Some(key.into()),
            value: value.into(),
        })
        .to_vec();
    let bytes = encode_named_table("Menu", &named).unwrap();
    assert_eq!(detect_format(&bytes, None), AssetFormat::StrTable);
    assert_eq!(named_table_name(&bytes), Some("Menu"));
    let parsed = StrTable::from_bytes(&bytes).unwrap();
    assert_eq!(parsed.dialect, StrFormatKind::ForzaNamed);
    assert_eq!(parsed.entries, named);
    for cut in 0..bytes.len() {
        assert!(StrTable::from_bytes(&bytes[..cut]).is_err(), "{cut}");
    }

    // Authentic ForzaTech LSB2 (LE & BE) with Section 0 UTF-16 + Section 1 UTF-8 key hash join
    for endian in [Endianness::Little, Endianness::Big] {
        let lsb2 = encode_lsb2_fixture(
            endian,
            &[
                (0x1234, "IDS_HERO_NAME", "Sparrow"),
                (0x5678, "IDS_GUILD_SEAL", "Guild Seal ✨"),
            ],
        )
        .expect("encode LSB2");
        assert_eq!(detect_format(&lsb2, Some("loc.str")), AssetFormat::StrTable);
        let parsed = StrTable::from_bytes(&lsb2).expect("parse LSB2");
        assert_eq!(parsed.dialect, StrFormatKind::ForzaLsb2);
        assert_eq!(parsed.entries.len(), 2);
        assert_eq!(parsed.entries[0].key.as_deref(), Some("IDS_HERO_NAME"));
        assert_eq!(parsed.entries[0].value, "Sparrow");
        assert_eq!(parsed.entries[1].key.as_deref(), Some("IDS_GUILD_SEAL"));
        assert_eq!(parsed.entries[1].value, "Guild Seal ✨");
    }
}

// ---------------------------------------------------------------------------
// 6. .zip / .minizip tests (real `zip 9.9` interop + Forza LZX 21/22 + ZIP64 + PGZP)
// ---------------------------------------------------------------------------

#[test]
fn zip_real_interop_forza_lzx_zip64_and_minizip() {
    // 6a. Real `zip 9.9` Store + Deflate interoperability
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut cursor);
        let store_opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        writer
            .start_file("Media/Data/Items.bxml", store_opts)
            .unwrap();
        writer.write_all(b"BXML_STORE_PAYLOAD").unwrap();

        let deflate_opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        writer
            .start_file("Media/Loc/en_US.str", deflate_opts)
            .unwrap();
        writer
            .write_all(b"FSTR_REPEATED_TEXT_".repeat(32).as_slice())
            .unwrap();
        writer.finish().unwrap();
    }
    let real_zip = cursor.into_inner();
    assert_eq!(
        detect_format(&real_zip, Some("mod.zip")),
        AssetFormat::ZipArchive
    );
    let summary = parse_zip_archive(&real_zip).expect("parse real zip 9.9 archive");
    assert_eq!(summary.total_entries, 2);
    assert_eq!(summary.entries[0].name, "Media/Data/Items.bxml");
    assert_eq!(
        summary.entries[0].compression_method,
        ZipCompressionMethod::Store
    );
    assert_eq!(summary.entries[1].name, "Media/Loc/en_US.str");
    assert_eq!(
        summary.entries[1].compression_method,
        ZipCompressionMethod::Deflate
    );
    assert!(!summary.has_forza_lzx);
    assert_eq!(summary.encrypted_entry_count, 0);
    assert_eq!(summary.suspicious_path_count, 0);

    // 6b. ForzaTech LZX 21, LZX Encrypted 22, bit-0 encrypted flag, suspicious path, ZIP64 (Matrix #18)
    let forza_zip = build_synthetic_zip(
        &[
            SyntheticZipEntry {
                name: "Media/Cars/Hero.modelbin",
                method: 21,
                general_purpose_flags: 0x0800,
                payload: b"LZX21_DATA",
                uncompressed_size: 4096,
                crc32: 0x1111_2222,
            },
            SyntheticZipEntry {
                name: "Media/Db/gamedb.slt",
                method: 22,
                general_purpose_flags: 0x0800,
                payload: b"LZX22_ENC",
                uncompressed_size: 8192,
                crc32: 0x3333_4444,
            },
            SyntheticZipEntry {
                name: "Media/FlagEnc.bin",
                method: 8,
                general_purpose_flags: 0x0801, // bit 0 encrypted
                payload: b"ENC",
                uncompressed_size: 100,
                crc32: 0x5555_6666,
            },
            SyntheticZipEntry {
                name: "../evil_escape.dll",
                method: 0,
                general_purpose_flags: 0x0800,
                payload: b"EVIL",
                uncompressed_size: 4,
                crc32: 0x7777_8888,
            },
        ],
        "ForzaTech archive",
        true, // force ZIP64 EOCD + ZIP64 extra field 0x0001
    )
    .expect("build Forza ZIP64");
    let z = parse_zip_archive(&forza_zip).expect("parse Forza ZIP64");
    assert!(z.is_zip64);
    assert_eq!(z.comment, "ForzaTech archive");
    assert_eq!(z.total_entries, 4);
    assert!(z.has_forza_lzx);
    assert!(z.has_forza_lzx_encrypted);
    assert_eq!(z.encrypted_entry_count, 2); // method 22 + bit-0 flag
    assert_eq!(z.suspicious_path_count, 1);
    assert_eq!(
        z.entries[0].compression_method,
        ZipCompressionMethod::ForzaLzx
    );
    assert_eq!(
        z.entries[1].compression_method,
        ZipCompressionMethod::ForzaLzxEncrypted
    );
    assert!(z.entries[1].is_encrypted);
    assert!(z.entries[2].is_flag_encrypted);
    assert!(z.entries[3].has_suspicious_path);

    // 6c. ForzaTech .minizip PGZP v100 & v101
    for ver in [100u32, 101u32] {
        let entry = |data, method| SyntheticMiniZipEntry {
            data,
            uncompressed_size: 1024,
            method,
        };
        // Two entries to a block, the second folder empty, the last block short.
        let mz_bytes = build_synthetic_minizip(
            ver,
            2,
            &[1, 0, 2],
            &[entry(&[1; 5], 21), entry(&[2; 8], 22), entry(&[3; 6], 31)],
        );
        assert_eq!(
            detect_format(&mz_bytes, Some("stream.minizip")),
            AssetFormat::MiniZip
        );
        let mz = parse_minizip(&mz_bytes).expect("parse PGZP minizip");
        assert_eq!(mz.version, ver);
        let got: Vec<_> = mz
            .entries
            .iter()
            .map(|e| (e.compressed_size, e.padding, e.folder))
            .collect();
        assert_eq!(got, [(5, 3, 0), (8, 0, 2), (6, 2, 2)]);
        for (e, byte) in mz.entries.iter().zip(1u8..) {
            let start = e.offset as usize;
            let data = &mz_bytes[start..start + e.compressed_size as usize];
            assert!(data.iter().all(|b| *b == byte), "{e:?}");
        }
        assert_eq!(mz.entries[2].compression_method, ZipCompressionMethod::Lz4);

        // Tables that contradict each other are refused.
        for (at, value) in [(24, 9u32), (36, 7), (44, 2)] {
            let mut bad = mz_bytes.clone();
            bad[at..at + 4].copy_from_slice(&value.to_le_bytes());
            assert!(parse_minizip(&bad).is_err(), "{at}");
        }
        assert_eq!(
            mz.entries[0].compression_method,
            ZipCompressionMethod::ForzaLzx
        );
        assert_eq!(
            mz.entries[1].compression_method,
            ZipCompressionMethod::ForzaLzxEncrypted
        );
    }
}

// ---------------------------------------------------------------------------
// 7. .slt / SQLite 3 schema inspection, SQL-injection defense & TFIT detection
// ---------------------------------------------------------------------------

#[test]
fn slt_real_sqlite_schema_adversarial_table_names_and_tfit_detection() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("gamedb.slt");

    // Populate a real SQLite 3 database including SQL-injection adversarial table names (Matrix #21)
    {
        let conn = rusqlite::Connection::open(&db_path).expect("create sqlite db");
        conn.execute_batch(
            r#"
            PRAGMA user_version = 42;
            PRAGMA application_id = 1178681932;

            CREATE TABLE weapons (
                id INTEGER PRIMARY KEY,
                slug TEXT NOT NULL UNIQUE,
                base_damage REAL DEFAULT 10.0
            );
            CREATE INDEX idx_weapons_damage ON weapons(base_damage);
            INSERT INTO weapons (id, slug, base_damage) VALUES (1, 'sword_iron', 35.5);
            INSERT INTO weapons (id, slug, base_damage) VALUES (2, 'axe_oak', 48.0);

            CREATE TABLE "evil""; DROP TABLE weapons; --" (
                k INTEGER PRIMARY KEY,
                v TEXT NOT NULL
            );
            CREATE INDEX "idx_evil" ON "evil""; DROP TABLE weapons; --"(v);
            INSERT INTO "evil""; DROP TABLE weapons; --" (k, v) VALUES (1, 'safe');

            CREATE TABLE "a""b""""c" (
                id INTEGER PRIMARY KEY
            );
            INSERT INTO "a""b""""c" (id) VALUES (7), (8), (9);
            "#,
        )
        .expect("seed sqlite db");
    }

    let db_bytes = std::fs::read(&db_path).expect("read sqlite bytes");
    assert_eq!(
        detect_format(&db_bytes, Some("gamedb.slt")),
        AssetFormat::SltSqlite
    );

    // Inspect both in-memory (zero-unsafe deserialize_read_exact) and on-disk (SQLITE_OPEN_READ_ONLY)
    for inspection in [
        inspect_slt_bytes(&db_bytes).expect("inspect_slt_bytes"),
        inspect_slt_file(&db_path).expect("inspect_slt_file"),
        match inspect_file(&db_path).expect("inspect_file .slt") {
            AssetInspection::Slt(s) => s,
            other => panic!("expected AssetInspection::Slt, got {other:?}"),
        },
    ] {
        let schema = match inspection {
            SltInspection::Sqlite3(s) => s,
            other => panic!("expected Sqlite3, got {other:?}"),
        };
        assert_eq!(schema.user_version, 42);
        assert_eq!(schema.application_id, 1_178_681_932);
        assert_eq!(schema.encoding, "UTF-8");
        assert_eq!(schema.tables.len(), 3);

        let weapons = schema
            .tables
            .iter()
            .find(|t| t.name == "weapons")
            .expect("weapons table");
        assert_eq!(weapons.row_count, Some(2));
        assert_eq!(weapons.primary_keys, vec!["id"]);
        assert_eq!(weapons.columns.len(), 3);
        assert!(weapons.columns[1].not_null);
        assert_eq!(weapons.columns[2].default_value.as_deref(), Some("10.0"));
        assert!(weapons
            .indexes
            .iter()
            .any(|i| i.name == "idx_weapons_damage"));

        let evil = schema
            .tables
            .iter()
            .find(|t| t.name == "evil\"; DROP TABLE weapons; --")
            .expect("adversarial SQL-injection table");
        assert_eq!(evil.row_count, Some(1));
        assert_eq!(evil.columns.len(), 2);
        assert_eq!(evil.indexes.len(), 1);

        let quotes = schema
            .tables
            .iter()
            .find(|t| t.name == "a\"b\"\"c")
            .expect("nested-quotes table");
        assert_eq!(quotes.row_count, Some(3));
    }

    // High-entropy TFIT-encrypted .slt detection (Matrix #22)
    let tfit_bytes: Vec<u8> = (0u8..=255).cycle().take(512).collect();
    let tfit_path = tmp.path().join("encrypted.slt");
    std::fs::write(&tfit_path, &tfit_bytes).expect("write tfit fixture");

    assert_eq!(
        detect_format(&tfit_bytes, Some("encrypted.slt")),
        AssetFormat::SltEncryptedTfit
    );
    assert!(matches!(
        inspect_slt_bytes(&tfit_bytes).expect("inspect TFIT bytes"),
        SltInspection::EncryptedTfit {
            size_bytes: 512,
            ..
        }
    ));
    assert!(matches!(
        inspect_slt_file(&tfit_path).expect("inspect TFIT file"),
        SltInspection::EncryptedTfit {
            size_bytes: 512,
            ..
        }
    ));
    assert!(matches!(
        open_slt_schema(&tfit_bytes),
        Err(FormatError::EncryptedNoKeys { format: "slt", .. })
    ));
}

// ---------------------------------------------------------------------------
// 8. Complete Adversarial & Malformed Safety Matrix (Zero Panics!)
// ---------------------------------------------------------------------------

#[test]
fn adversarial_malformed_matrix_never_panics() {
    // Matrix #1: empty, 1-3 bytes, magic-only slices across all 7 parsers
    for tiny in [
        &[][..],
        &[0x00][..],
        &[0x62, 0x75][..],
        &[0x62, 0x75, 0x72][..],
        &GRUB_MAGIC_LE[..],
        b"BXML",
        b"FSTR",
        b"DXBC",
        b"TXCB",
        b"PGZP",
        b"PK\x05\x06",
    ] {
        if tiny.is_empty() {
            assert_eq!(detect_format(tiny, None), AssetFormat::Unknown);
        }
        assert!(parse_modelbin(tiny).is_err());
        assert!(parse_swatchbin(tiny, false).is_err());
        assert!(parse_materialbin(tiny).is_err());
        assert!(parse_shaderbin(tiny).is_err());
        assert!(BxmlDocument::from_bytes(tiny).is_err());
        assert!(StrTable::from_bytes(tiny).is_err());
        assert!(parse_zip_archive(tiny).is_err());
        assert!(parse_minizip(tiny).is_err());
    }

    // Matrix #2: Grub v1.1 blob_count = 0xFFFF_FFFF in 24-byte slice (OOM guard)
    let mut oom_grub = Vec::new();
    oom_grub.extend_from_slice(&GRUB_MAGIC_LE);
    oom_grub.extend_from_slice(&[1, 1, 0, 0]);
    oom_grub.extend_from_slice(&20u32.to_le_bytes()); // header_size
    oom_grub.extend_from_slice(&24u32.to_le_bytes()); // total_size
    oom_grub.extend_from_slice(&u32::MAX.to_le_bytes()); // blob_count = 0xFFFF_FFFF
    oom_grub.extend_from_slice(&[0u8; 4]);
    assert!(matches!(
        parse_modelbin(&oom_grub),
        Err(FormatError::BoundsOverflow { .. })
    ));

    // Matrix #3: Grub blob entry with data_offset = 0xFFFF_FFF0, data_size = 0x20 (u32 wraparound)
    let mut wrap_grub = Vec::new();
    wrap_grub.extend_from_slice(&GRUB_MAGIC_LE);
    wrap_grub.extend_from_slice(&[1, 1, 0, 0]);
    wrap_grub.extend_from_slice(&44u32.to_le_bytes());
    wrap_grub.extend_from_slice(&44u32.to_le_bytes());
    wrap_grub.extend_from_slice(&1u32.to_le_bytes()); // 1 blob
    wrap_grub.extend_from_slice(&u32::from_be_bytes(*b"Modl").to_le_bytes());
    wrap_grub.extend_from_slice(&[1, 0, 0, 0]); // ver + meta_count = 0
    wrap_grub.extend_from_slice(&0u32.to_le_bytes()); // meta_offset
    wrap_grub.extend_from_slice(&0xFFFF_FFF0u32.to_le_bytes()); // data_offset
    wrap_grub.extend_from_slice(&0x20u32.to_le_bytes()); // data_size
    wrap_grub.extend_from_slice(&0x20u32.to_le_bytes());
    assert!(matches!(
        parse_modelbin(&wrap_grub),
        Err(FormatError::Truncated { .. } | FormatError::BoundsOverflow { .. })
    ));

    // Matrix #4: Grub metadata entry with rel_offset = 0xFFFF, size = 0xFFF
    let mut bad_meta = Vec::new();
    bad_meta.extend_from_slice(&GRUB_MAGIC_LE);
    bad_meta.extend_from_slice(&[1, 1, 0, 0]);
    bad_meta.extend_from_slice(&52u32.to_le_bytes());
    bad_meta.extend_from_slice(&52u32.to_le_bytes());
    bad_meta.extend_from_slice(&1u32.to_le_bytes());
    bad_meta.extend_from_slice(&u32::from_be_bytes(*b"Modl").to_le_bytes());
    bad_meta.extend_from_slice(&[1, 0]);
    bad_meta.extend_from_slice(&1u16.to_le_bytes()); // meta_count = 1
    bad_meta.extend_from_slice(&44u32.to_le_bytes()); // meta_offset = 44
    bad_meta.extend_from_slice(&52u32.to_le_bytes()); // data_offset
    bad_meta.extend_from_slice(&0u32.to_le_bytes()); // data_size
    bad_meta.extend_from_slice(&0u32.to_le_bytes());
    // Metadata entry at 44
    bad_meta.extend_from_slice(&u32::from_be_bytes(*b"Name").to_le_bytes());
    bad_meta.extend_from_slice(&0xFFF0u16.to_le_bytes()); // size = 0xFFF
    bad_meta.extend_from_slice(&0xFFFFu16.to_le_bytes()); // rel_offset = 0xFFFF
    assert!(matches!(
        parse_modelbin(&bad_meta),
        Err(FormatError::Truncated { .. } | FormatError::BoundsOverflow { .. })
    ));

    // Matrix #7: SwatchBin width=0, height=100_000, mip_count=0
    let mut bad_txcb = vec![0u8; 32];
    bad_txcb[0..4].copy_from_slice(b"TXCB");
    bad_txcb[4..6].copy_from_slice(&1u16.to_le_bytes());
    bad_txcb[8..12].copy_from_slice(&0u32.to_le_bytes()); // width = 0
    bad_txcb[12..16].copy_from_slice(&64u32.to_le_bytes());
    bad_txcb[16..20].copy_from_slice(&1u32.to_le_bytes());
    bad_txcb[20..22].copy_from_slice(&1u16.to_le_bytes());
    bad_txcb[22..24].copy_from_slice(&1u16.to_le_bytes());
    assert!(matches!(
        parse_swatchbin(&bad_txcb, false),
        Err(FormatError::BoundsOverflow { .. })
    ));
    bad_txcb[8..12].copy_from_slice(&100_000u32.to_le_bytes());
    assert!(matches!(
        parse_swatchbin(&bad_txcb, false),
        Err(FormatError::BoundsOverflow { .. })
    ));
    bad_txcb[8..12].copy_from_slice(&64u32.to_le_bytes());
    bad_txcb[20..22].copy_from_slice(&0u16.to_le_bytes()); // mip_count = 0
    assert!(matches!(
        parse_swatchbin(&bad_txcb, false),
        Err(FormatError::BoundsOverflow { .. })
    ));

    // Matrix #8: DXBC with chunk_count = 0xFFFF_FFFF & chunk offset past EOF
    let mut oom_dxbc = Vec::new();
    oom_dxbc.extend_from_slice(b"DXBC");
    oom_dxbc.extend_from_slice(&[0u8; 16]);
    oom_dxbc.extend_from_slice(&1u32.to_le_bytes());
    oom_dxbc.extend_from_slice(&32u32.to_le_bytes());
    oom_dxbc.extend_from_slice(&u32::MAX.to_le_bytes());
    assert!(matches!(
        parse_shaderbin(&oom_dxbc),
        Err(FormatError::BoundsOverflow { .. })
    ));

    let mut oob_dxbc = oom_dxbc.clone();
    oob_dxbc[24..28].copy_from_slice(&36u32.to_le_bytes());
    oob_dxbc[28..32].copy_from_slice(&1u32.to_le_bytes());
    oob_dxbc.extend_from_slice(&9999u32.to_le_bytes());
    assert!(matches!(
        parse_shaderbin(&oob_dxbc),
        Err(FormatError::Truncated { .. })
    ));

    // Matrix #10: BXML string_count = 0x7FFF_FFFF in small buffer
    let mut oom_bxml = Vec::new();
    oom_bxml.extend_from_slice(b"BXML");
    oom_bxml.push(2);
    oom_bxml.extend_from_slice(&0x7FFF_FFFFi32.to_le_bytes());
    oom_bxml.extend_from_slice(&8i32.to_le_bytes());
    oom_bxml.extend_from_slice(&[0u8; 8]);
    assert!(matches!(
        BxmlDocument::from_bytes(&oom_bxml),
        Err(FormatError::BoundsOverflow { .. })
    ));

    // Matrix #10b: BXML attr_count = 255 and child_count = 0x7FFF in a tiny buffer
    let mut oom_bxml_attr = raw_bxml_header(2, &["R"]);
    oom_bxml_attr.extend_from_slice(&[0x03, 0, 0xFF]);
    assert!(matches!(
        BxmlDocument::from_bytes(&oom_bxml_attr),
        Err(FormatError::Truncated { .. })
    ));
    let mut oom_bxml_child = raw_bxml_header(2, &["R"]);
    oom_bxml_child.extend_from_slice(&[0x05, 0]);
    oom_bxml_child.extend_from_slice(&0x7FFFi16.to_le_bytes());
    assert!(matches!(
        BxmlDocument::from_bytes(&oom_bxml_child),
        Err(FormatError::Truncated { .. })
    ));

    // Matrix #15: .str odd UTF-16LE byte length, unpaired surrogate 0xD800, invalid UTF-8
    let mut odd_utf16 = Vec::new();
    odd_utf16.extend_from_slice(b"FSTR");
    odd_utf16.extend_from_slice(&1u16.to_le_bytes());
    odd_utf16.push(1); // UTF-16LE
    odd_utf16.push(0x02);
    odd_utf16.extend_from_slice(&1u32.to_le_bytes());
    odd_utf16.extend_from_slice(&0u32.to_le_bytes());
    odd_utf16.extend_from_slice(&1u64.to_le_bytes());
    odd_utf16.extend_from_slice(&0u32.to_le_bytes());
    odd_utf16.extend_from_slice(&3u32.to_le_bytes()); // odd byte length!
    odd_utf16.extend_from_slice(&[0x41, 0x00, 0x42]);
    assert!(matches!(
        StrTable::from_bytes(&odd_utf16),
        Err(FormatError::InvalidUtf8 { .. })
    ));

    let mut bad_surrogate = odd_utf16.clone();
    bad_surrogate[28..32].copy_from_slice(&2u32.to_le_bytes());
    bad_surrogate.truncate(34);
    bad_surrogate[32..34].copy_from_slice(&0xD800u16.to_le_bytes());
    assert!(matches!(
        StrTable::from_bytes(&bad_surrogate),
        Err(FormatError::InvalidUtf8 { .. })
    ));

    let mut bad_utf8 = bad_surrogate.clone();
    bad_utf8[6] = 0; // UTF-8
    bad_utf8[32..34].copy_from_slice(&[0xFF, 0xFE]);
    assert!(matches!(
        StrTable::from_bytes(&bad_utf8),
        Err(FormatError::InvalidUtf8 { .. })
    ));

    // Matrix #16: LSB2 with section_size = 0 and OOB section offset
    let mut bad_lsb2 = encode_lsb2_fixture(Endianness::Little, &[(1, "k", "v")]).unwrap();
    bad_lsb2[28..32].copy_from_slice(&0u32.to_le_bytes()); // sec0_size = 0
    assert!(matches!(
        StrTable::from_bytes(&bad_lsb2),
        Err(FormatError::CorruptArchive { .. })
    ));
    let mut oob_lsb2 = encode_lsb2_fixture(Endianness::Little, &[(1, "k", "v")]).unwrap();
    oob_lsb2[20..24].copy_from_slice(&99999u32.to_le_bytes()); // sec0_offset past EOF
    assert!(matches!(
        StrTable::from_bytes(&oob_lsb2),
        Err(FormatError::Truncated { .. })
    ));

    // Matrix #17: ZIP missing EOCD, overlapping CD, total_entries = 0xFFFF in 40-byte file, bad PK\x01\x02
    assert!(matches!(
        parse_zip_archive(&[0xAA; 64]),
        Err(FormatError::CorruptArchive { .. })
    ));
    let mut overlap_zip = vec![0u8; 40];
    overlap_zip[18..22].copy_from_slice(b"PK\x05\x06");
    overlap_zip[28..30].copy_from_slice(&1u16.to_le_bytes()); // total_entries = 1
    overlap_zip[30..34].copy_from_slice(&100u32.to_le_bytes()); // cd_size = 100 > eocd_pos(18)
    overlap_zip[34..38].copy_from_slice(&0u32.to_le_bytes()); // cd_offset = 0
    assert!(matches!(
        parse_zip_archive(&overlap_zip),
        Err(FormatError::CorruptArchive { .. })
    ));

    let mut oom_zip = vec![0u8; 40];
    oom_zip[18..22].copy_from_slice(b"PK\x05\x06");
    oom_zip[28..30].copy_from_slice(&0xFFFEu16.to_le_bytes()); // 65534 entries in 18 bytes CD
    oom_zip[30..34].copy_from_slice(&18u32.to_le_bytes());
    oom_zip[34..38].copy_from_slice(&0u32.to_le_bytes());
    assert!(matches!(
        parse_zip_archive(&oom_zip),
        Err(FormatError::Truncated { .. })
    ));

    let mut bad_cd_sig = vec![0u8; 68];
    bad_cd_sig[0..4].copy_from_slice(b"XXXX"); // invalid CD signature (expected PK\x01\x02)
    bad_cd_sig[46..50].copy_from_slice(b"PK\x05\x06");
    bad_cd_sig[56..58].copy_from_slice(&1u16.to_le_bytes()); // 1 entry
    bad_cd_sig[58..62].copy_from_slice(&46u32.to_le_bytes()); // cd_size = 46
    bad_cd_sig[62..66].copy_from_slice(&0u32.to_le_bytes()); // cd_offset = 0
    assert!(matches!(
        parse_zip_archive(&bad_cd_sig),
        Err(FormatError::CorruptArchive { .. })
    ));

    // Matrix #19: MiniZip files_per_chunk = 0 with num_dir_entries = 5, num_folders = 0xFFFF_FFFF
    let mut div0_mz = build_synthetic_minizip(101, 0, &[], &[]);
    div0_mz[12..16].copy_from_slice(&5u32.to_le_bytes()); // num_dir_entries = 5
    assert!(matches!(
        parse_minizip(&div0_mz),
        Err(FormatError::BoundsOverflow { .. })
    ));

    let mut oom_mz = build_synthetic_minizip(101, 16, &[], &[]);
    oom_mz[16..20].copy_from_slice(&u32::MAX.to_le_bytes()); // num_folders = 0xFFFF_FFFF
    assert!(matches!(
        parse_minizip(&oom_mz),
        Err(FormatError::BoundsOverflow { .. })
    ));

    // Matrix #20: Empty slice, valid SQLite magic + truncated 50 bytes, bad page size 0/1000, corrupt B-tree
    assert!(matches!(
        inspect_slt_bytes(&[]),
        Err(FormatError::Truncated { .. })
    ));

    let mut trunc_sql = vec![0u8; 50];
    trunc_sql[0..16].copy_from_slice(&SQLITE_MAGIC);
    assert!(matches!(
        inspect_slt_bytes(&trunc_sql),
        Err(FormatError::Truncated { .. })
    ));

    let mut bad_ps0 = vec![0u8; 4096];
    bad_ps0[0..16].copy_from_slice(&SQLITE_MAGIC);
    bad_ps0[16..18].copy_from_slice(&0u16.to_be_bytes());
    assert!(matches!(
        inspect_slt_bytes(&bad_ps0),
        Err(FormatError::SqliteError(_))
    ));

    let mut bad_ps1000 = vec![0u8; 4096];
    bad_ps1000[0..16].copy_from_slice(&SQLITE_MAGIC);
    bad_ps1000[16..18].copy_from_slice(&1000u16.to_be_bytes());
    assert!(matches!(
        inspect_slt_bytes(&bad_ps1000),
        Err(FormatError::SqliteError(_))
    ));

    let mut corrupt_btree = vec![0xFFu8; 4096];
    corrupt_btree[0..16].copy_from_slice(&SQLITE_MAGIC);
    corrupt_btree[16..18].copy_from_slice(&4096u16.to_be_bytes());
    assert!(matches!(
        inspect_slt_bytes(&corrupt_btree),
        Err(FormatError::SqliteError(_))
    ));
}

#[test]
fn str_table_lsbl_v1_parses_cleanly() {
    // Construct minimal valid LSBL v1 (1 section, 1 UTF-16LE string "Hi")
    let mut sec0 = Vec::new();
    let utf16_hi: [u8; 6] = [b'H', 0, b'i', 0, 0, 0];
    let sec0_size = (8 + 8 + utf16_hi.len()) as u32;
    sec0.extend_from_slice(&sec0_size.to_le_bytes());
    sec0.extend_from_slice(&1u32.to_le_bytes()); // entry_count
    sec0.extend_from_slice(&0xABCDu16.to_le_bytes()); // hash
    sec0.extend_from_slice(&0u16.to_le_bytes()); // reserved
    sec0.extend_from_slice(&0u32.to_le_bytes()); // wchar_offset
    sec0.extend_from_slice(&utf16_hi);

    let mut lsbl = Vec::new();
    lsbl.extend_from_slice(b"LSBL");
    lsbl.extend_from_slice(&16u32.to_le_bytes()); // header_size
    lsbl.extend_from_slice(&1u32.to_le_bytes()); // section_count
    lsbl.extend_from_slice(&16u32.to_le_bytes()); // section 0 offset
    lsbl.extend_from_slice(&sec0);

    assert_eq!(detect_format(&lsbl, Some("v1.str")), AssetFormat::StrTable);
    let parsed = StrTable::from_bytes(&lsbl).expect("parse LSBL v1");
    assert_eq!(parsed.dialect, StrFormatKind::ForzaLsbl);
    assert_eq!(parsed.entries.len(), 1);
    assert_eq!(parsed.entries[0].key_hash, 0xABCD);
    assert_eq!(parsed.entries[0].value, "Hi");
}

#[test]
fn inspect_bytes_serializes_cleanly_to_json_for_all_formats() {
    let mut mb = GrubBundleBuilder::new_v1_1(Endianness::Little);
    mb.add_blob(*b"Modl", 1, 0, vec![1, 2], &[]);
    let model = inspect_bytes(&mb.build().unwrap(), Some("a.modelbin")).unwrap();
    assert_eq!(serde_json::to_value(&model).unwrap()["format"], "model_bin");

    let sw_spec = SwatchBinSpec {
        width: 64,
        height: 64,
        depth: 1,
        mip_count: 1,
        array_size: 1,
        dxgi_format: DxgiFormat::Bc7Unorm,
        is_cubemap: false,
        guid: None,
    };
    let swatch = inspect_bytes(
        &encode_swatchbin_grub_pc(&sw_spec, &[0u8; 8]).unwrap(),
        Some("a.swatchbin"),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(&swatch).unwrap()["format"],
        "swatch_bin"
    );

    let mat = inspect_bytes(
        &encode_standalone_material(1, 0, &[(*b"MATI", &[0u8; 4])]).unwrap(),
        Some("a.materialbin"),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(&mat).unwrap()["format"],
        "material_bin"
    );

    let shader = inspect_bytes(
        &encode_dxbc_container(&[(*b"DXIL", &[1, 2, 3, 4])]).unwrap(),
        Some("a.shaderbin"),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(&shader).unwrap()["format"],
        "shader_bin"
    );

    let bxml = inspect_bytes(
        &BxmlDocument::new(BxmlNode::new("Root")).to_bytes().unwrap(),
        Some("test.bxml"),
    )
    .unwrap();
    let json_val = serde_json::to_value(&bxml).unwrap();
    assert_eq!(json_val["format"], "bxml");
    assert_eq!(json_val["root_tag"], "Root");

    let str_tbl = inspect_bytes(
        &StrTable {
            dialect: StrFormatKind::FstrUtf8,
            version: 1,
            entries: vec![],
        }
        .to_bytes(StrEncoding::Utf8)
        .unwrap(),
        Some("en.str"),
    )
    .unwrap();
    let str_json = serde_json::to_value(&str_tbl).unwrap();
    assert_eq!(str_json["format"], "str_table");
    assert_eq!(str_json["dialect"], "fstr_utf8");

    let zip_b = build_synthetic_zip(&[], "", false).unwrap();
    let zip_insp = inspect_bytes(&zip_b, Some("a.zip")).unwrap();
    assert_eq!(
        serde_json::to_value(&zip_insp).unwrap()["format"],
        "zip_archive"
    );

    let mz = inspect_bytes(
        &build_synthetic_minizip(101, 16, &[], &[]),
        Some("a.minizip"),
    )
    .unwrap();
    assert_eq!(serde_json::to_value(&mz).unwrap()["format"], "mini_zip");

    let tfit = inspect_bytes(&[0xAB; 32], Some("gamedb.slt")).unwrap();
    let tfit_json = serde_json::to_value(&tfit).unwrap();
    assert_eq!(tfit_json["format"], "slt");
    assert_eq!(tfit_json["kind"], "encrypted_tfit");

    // R2-9: Verify SltInspection::Sqlite3 serializes cleanly with zero tag collisions
    let tmp_sql = tempfile::tempdir().expect("tempdir for sqlite json");
    let sql_path = tmp_sql.path().join("json_test.slt");
    {
        let conn = rusqlite::Connection::open(&sql_path).expect("create sqlite db");
        conn.execute_batch(
            "CREATE TABLE items (id INTEGER PRIMARY KEY); INSERT INTO items VALUES (1);",
        )
        .expect("seed sqlite db");
    }
    let sql_bytes = std::fs::read(&sql_path).expect("read sqlite bytes");
    let sql_insp = inspect_bytes(&sql_bytes, Some("json_test.slt")).expect("inspect sqlite bytes");
    let sql_json = serde_json::to_value(&sql_insp).expect("serialize Sqlite3 AssetInspection");
    assert_eq!(sql_json["format"], "slt");
    assert_eq!(sql_json["kind"], "sqlite3");
    assert_eq!(sql_json["tables"][0]["name"], "items");
    assert_eq!(sql_json["tables"][0]["row_count"], 1);

    let unknown = inspect_bytes(b"\xde\xad\xbe\xef", Some("mystery.bin")).unwrap();
    let unk_json = serde_json::to_value(&unknown).unwrap();
    assert_eq!(unk_json["format"], "unknown");
    assert_eq!(unk_json["magic_hex"], "deadbeef");
}

// ---------------------------------------------------------------------------
// 9. Iteration 2 Regression Suite (Challenger 2 B1-B7 & Hardening N1-N5 / R2)
// ---------------------------------------------------------------------------

#[test]
fn regression_c2_b1_bxml_interned_string_clone_oom_bomb_rejected() {
    // ~62 KiB BXML: one 32 KiB string referenced by 15,000 leaf tags (~480 MiB without a budget).
    let long = "A".repeat(32_000);
    let mut buf = raw_bxml_header(2, &[long.as_str()]);
    buf.extend_from_slice(&[0x05, 0]);
    buf.extend_from_slice(&15_000i16.to_le_bytes());
    for _ in 0..15_000 {
        buf.extend_from_slice(&[0x01, 0]);
    }

    let err = BxmlDocument::from_bytes(&buf)
        .expect_err("interned-string clone bomb must fail with BoundsOverflow");
    assert!(
        matches!(err, FormatError::BoundsOverflow { .. }),
        "expected BoundsOverflow, got {err:?}"
    );
}

#[test]
fn regression_c2_b2_bxml_nested_vec_with_capacity_oom_bomb_rejected_immediately() {
    // 256 nested nodes each claiming 4096 children, padded so each claim alone looks plausible.
    let mut buf = raw_bxml_header(2, &["N"]);
    for _ in 0..256 {
        buf.extend_from_slice(&[0x05, 0]);
        buf.extend_from_slice(&4_096i16.to_le_bytes());
    }
    buf.extend(std::iter::repeat_n(0u8, 4_096 * 2));

    let err = BxmlDocument::from_bytes(&buf)
        .expect_err("nested pending-child pre-allocation bomb must be rejected early");
    assert!(
        matches!(
            err,
            FormatError::Truncated {
                context: "bxml.node.pending_children",
                ..
            }
        ),
        "expected early pending_children rejection (not DepthLimitExceeded), got {err:?}"
    );
}

#[test]
fn regression_c2_b3_str_table_lsb2_overlapping_offset_oom_bomb_rejected() {
    // 64.8 KiB LSB2: 4,000 Section 0 records all pointing to wchar_offset = 0 of a 16,384-char string.
    let str_count: u32 = 4_000;
    let utf16_chars: usize = 16_384;
    let sec0_size = 8 + (str_count as usize) * 8 + (utf16_chars + 1) * 2;
    let header_size: u32 = 24; // 4 magic + 4 flags + 2 ver + 2 res + 4 hdr_size + 4 sec_cnt + 1*4 offset

    let mut buf = Vec::with_capacity(header_size as usize + sec0_size);
    buf.extend_from_slice(b"LSB2");
    buf.extend_from_slice(&0u32.to_le_bytes()); // little-endian
    buf.extend_from_slice(&2u16.to_le_bytes()); // version 2
    buf.extend_from_slice(&0u16.to_le_bytes()); // reserved
    buf.extend_from_slice(&header_size.to_le_bytes());
    buf.extend_from_slice(&1u32.to_le_bytes()); // section_count = 1
    buf.extend_from_slice(&header_size.to_le_bytes()); // sec0 offset

    // Section 0
    buf.extend_from_slice(&(sec0_size as u32).to_le_bytes());
    buf.extend_from_slice(&str_count.to_le_bytes());
    for i in 0..str_count {
        buf.extend_from_slice(&(i as u16).to_le_bytes()); // hash
        buf.extend_from_slice(&0u16.to_le_bytes()); // reserved
        buf.extend_from_slice(&0u32.to_le_bytes()); // shared wchar_offset = 0
    }
    for _ in 0..utf16_chars {
        buf.extend_from_slice(&(u16::from(b'A')).to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes()); // NUL terminator

    let err = StrTable::from_bytes(&buf)
        .expect_err("LSB2 Section 0 overlapping-offset OOM bomb must fail with BoundsOverflow");
    assert!(
        matches!(err, FormatError::BoundsOverflow { .. }),
        "expected BoundsOverflow, got {err:?}"
    );

    // Also test Section 1 overlapping key offsets: 4,000 distinct hashes sharing one 16 KiB UTF-8 key.
    let mut sec0 = Vec::new();
    sec0.extend_from_slice(&8u32.to_le_bytes()); // sec0_size = 8 (0 entries)
    sec0.extend_from_slice(&0u32.to_le_bytes()); // str_count = 0

    let key_count: u32 = 4_000;
    let key_len: usize = 16_384;
    let sec1_size = 8 + (key_count as usize) * 8 + key_len + 1;
    let mut sec1 = Vec::with_capacity(sec1_size);
    sec1.extend_from_slice(&(sec1_size as u32).to_le_bytes());
    sec1.extend_from_slice(&key_count.to_le_bytes());
    for i in 0..key_count {
        sec1.extend_from_slice(&(i as u16).to_le_bytes()); // distinct u16 hash
        sec1.extend_from_slice(&0u16.to_le_bytes()); // line
        sec1.extend_from_slice(&0u32.to_le_bytes()); // shared byte_offset = 0
    }
    sec1.extend(std::iter::repeat_n(b'K', key_len));
    sec1.push(0); // NUL terminator

    let hdr2_size: u32 = 28;
    let mut buf2 = Vec::with_capacity(hdr2_size as usize + sec0.len() + sec1.len());
    buf2.extend_from_slice(b"LSB2");
    buf2.extend_from_slice(&0u32.to_le_bytes());
    buf2.extend_from_slice(&2u16.to_le_bytes());
    buf2.extend_from_slice(&0u16.to_le_bytes());
    buf2.extend_from_slice(&hdr2_size.to_le_bytes());
    buf2.extend_from_slice(&2u32.to_le_bytes()); // 2 sections
    buf2.extend_from_slice(&hdr2_size.to_le_bytes());
    buf2.extend_from_slice(&(hdr2_size + sec0.len() as u32).to_le_bytes());
    buf2.extend_from_slice(&sec0);
    buf2.extend_from_slice(&sec1);

    let err2 = StrTable::from_bytes(&buf2)
        .expect_err("LSB2 Section 1 overlapping-offset OOM bomb must fail with BoundsOverflow");
    assert!(
        matches!(err2, FormatError::BoundsOverflow { .. }),
        "expected BoundsOverflow for Section 1 bomb, got {err2:?}"
    );
}

#[test]
fn regression_c2_b4_grub_shared_metadata_offset_amplification_bomb_rejected() {
    // 56.2 KiB Grub v1.1: 2,000 blobs each declaring metadata_count=1024 sharing one 8 KiB table.
    let blob_count: u32 = 2_000;
    let meta_per_blob: u16 = 1_024;
    let meta_table_offset: u32 = 20 + blob_count * 24;
    let meta_table_bytes: u32 = u32::from(meta_per_blob) * 8;
    let total_size: u32 = meta_table_offset + meta_table_bytes;

    let mut buf = Vec::with_capacity(total_size as usize);
    buf.extend_from_slice(&GRUB_MAGIC_LE);
    buf.extend_from_slice(&[1, 1, 0, 0]); // v1.1 + reserved
    buf.extend_from_slice(&total_size.to_le_bytes()); // header_size
    buf.extend_from_slice(&total_size.to_le_bytes()); // total_size
    buf.extend_from_slice(&blob_count.to_le_bytes());

    for _ in 0..blob_count {
        buf.extend_from_slice(&u32::from_be_bytes(*b"Modl").to_le_bytes());
        buf.extend_from_slice(&[1, 0]);
        buf.extend_from_slice(&meta_per_blob.to_le_bytes());
        buf.extend_from_slice(&meta_table_offset.to_le_bytes()); // shared!
        buf.extend_from_slice(&total_size.to_le_bytes()); // data_offset (0 bytes at EOF)
        buf.extend_from_slice(&0u32.to_le_bytes()); // data_size
        buf.extend_from_slice(&0u32.to_le_bytes()); // data_size_secondary
    }
    for _ in 0..meta_per_blob {
        buf.extend_from_slice(&u32::from_be_bytes(*b"Name").to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes()); // size=0, version=0
        buf.extend_from_slice(&0u16.to_le_bytes()); // rel_offset=0
    }

    let err = parse_modelbin(&buf)
        .expect_err("Grub shared metadata_offset amplification bomb must fail with BoundsOverflow");
    assert!(
        matches!(
            err,
            FormatError::BoundsOverflow {
                context: "grub.total_metadata",
                ..
            }
        ),
        "expected grub.total_metadata BoundsOverflow, got {err:?}"
    );

    // Also verify standalone materialbin preserves full u16 version numbers without u8 truncation (R2-6)
    // and Grub materialbin deduplicates TRef paths in insertion order.
    let mat_u16 = encode_standalone_material(300, 400, &[(*b"MATI", &[1, 2, 3, 4])]).unwrap();
    let mat_u16_parsed = parse_materialbin(&mat_u16).expect("parse standalone material u16");
    assert_eq!(mat_u16_parsed.chunks[0].version_major, 300);
    assert_eq!(mat_u16_parsed.chunks[0].version_minor, 400);

    let mut mat_grub = GrubBundleBuilder::new_v1_1(Endianness::Little);
    mat_grub.add_blob(
        *b"MatI",
        1,
        0,
        vec![0; 4],
        &[
            (*b"Name", 0, b"hero_mat\0"),
            (*b"TRef", 0, b"tex/diffuse.swatchbin\0"),
            (*b"TRef", 0, b"tex/diffuse.swatchbin\0"),
            (*b"TRef", 0, b"tex/normal.swatchbin\0"),
        ],
    );
    let mat_grub_bytes = mat_grub.build().unwrap();
    // R2-4: mixed-case MatI without extension hint detected as MaterialBin!
    assert_eq!(
        detect_format(&mat_grub_bytes, None),
        AssetFormat::MaterialBin
    );
    let mat_grub_parsed = parse_materialbin(&mat_grub_bytes).expect("parse grub MatI");
    assert_eq!(
        mat_grub_parsed.resource_paths,
        vec!["hero_mat", "tex/diffuse.swatchbin", "tex/normal.swatchbin"]
    );
}

#[test]
fn regression_c2_b5_slt_like_escape_preserves_sqlite_prefix_user_tables() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("like_escape.slt");
    {
        let conn = rusqlite::Connection::open(&db_path).expect("create sqlite db");
        conn.execute_batch(
            r#"
            CREATE TABLE sqlite1 (id INTEGER PRIMARY KEY AUTOINCREMENT);
            CREATE TABLE sqlitex_weapons (id INTEGER PRIMARY KEY, name TEXT);
            CREATE TABLE normal_tbl (id INTEGER PRIMARY KEY);
            INSERT INTO sqlite1 DEFAULT VALUES;
            INSERT INTO sqlitex_weapons (id, name) VALUES (1, 'axe');
            "#,
        )
        .expect("seed tables");
    }
    let db_bytes = std::fs::read(&db_path).expect("read db");
    for insp in [
        inspect_slt_bytes(&db_bytes).expect("inspect bytes"),
        inspect_slt_file(&db_path).expect("inspect file"),
    ] {
        let SltInspection::Sqlite3(schema) = insp else {
            panic!("expected Sqlite3");
        };
        let names: Vec<&str> = schema.tables.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["normal_tbl", "sqlite1", "sqlitex_weapons"]);
        assert!(
            !names.contains(&"sqlite_sequence"),
            "internal sqlite_sequence table must remain excluded"
        );
    }
}

#[test]
fn regression_c2_b6_dxbc_rejects_offset_table_past_declared_size_and_header_overlap() {
    // Case 1: declared_size = 32, chunk_count = 1 in 64-byte buffer (offset table past declared_size)
    let mut past_declared = vec![0u8; 64];
    past_declared[0..4].copy_from_slice(b"DXBC");
    past_declared[20..24].copy_from_slice(&1u32.to_le_bytes()); // version
    past_declared[24..28].copy_from_slice(&32u32.to_le_bytes()); // declared_size = 32
    past_declared[28..32].copy_from_slice(&1u32.to_le_bytes()); // chunk_count = 1
    past_declared[32..36].copy_from_slice(&0u32.to_le_bytes()); // offset[0] = 0 (past declared_size!)
    assert!(matches!(
        parse_shaderbin(&past_declared),
        Err(FormatError::Truncated { .. })
    ));

    // Case 2: declared_size = 64, chunk_count = 1, offset[0] = 0 (overlaps DXBC header)
    let mut hdr_overlap = past_declared.clone();
    hdr_overlap[24..28].copy_from_slice(&64u32.to_le_bytes());
    assert!(matches!(
        parse_shaderbin(&hdr_overlap),
        Err(FormatError::CorruptArchive { .. })
    ));

    // Case 3: declared_size = 64, chunk_count = 1, offset[0] = 32 (overlaps chunk offset table; min is 36)
    let mut tbl_overlap = hdr_overlap;
    tbl_overlap[32..36].copy_from_slice(&32u32.to_le_bytes());
    assert!(matches!(
        parse_shaderbin(&tbl_overlap),
        Err(FormatError::CorruptArchive { .. })
    ));
}

#[test]
fn regression_c2_b7_zip64_eocd_overlapping_locator_rejected() {
    // Case 1: z64_pos = 36, record_size = 44, loc_pos = 56 (36 + 56 = 92 > 56 -> overlaps locator!)
    let mut overlap = vec![0u8; 98];
    overlap[36..40].copy_from_slice(b"PK\x06\x06");
    overlap[40..48].copy_from_slice(&44u64.to_le_bytes());
    overlap[56..60].copy_from_slice(b"PK\x06\x07");
    overlap[64..72].copy_from_slice(&36u64.to_le_bytes()); // z64_eocd_offset = 36
    overlap[72..76].copy_from_slice(&1u32.to_le_bytes());
    overlap[76..80].copy_from_slice(b"PK\x05\x06");
    assert!(matches!(
        parse_zip_archive(&overlap),
        Err(FormatError::CorruptArchive { .. })
    ));

    // Case 2: z64_pos = 0, loc_pos = 56, record_size = 45 (12 + 45 = 57 > 56 -> extensible data overlaps locator!)
    let mut ext_overlap = vec![0u8; 98];
    ext_overlap[0..4].copy_from_slice(b"PK\x06\x06");
    ext_overlap[4..12].copy_from_slice(&45u64.to_le_bytes());
    ext_overlap[56..60].copy_from_slice(b"PK\x06\x07");
    ext_overlap[64..72].copy_from_slice(&0u64.to_le_bytes()); // z64_eocd_offset = 0
    ext_overlap[72..76].copy_from_slice(&1u32.to_le_bytes());
    ext_overlap[76..80].copy_from_slice(b"PK\x05\x06");
    assert!(matches!(
        parse_zip_archive(&ext_overlap),
        Err(FormatError::CorruptArchive { .. })
    ));

    // R2-4: Empty ZIP64 archive starting with PK\x06\x06 detected as ZipArchive without extension hint
    let empty_zip64 = build_synthetic_zip(&[], "", true).expect("build empty ZIP64");
    assert!(empty_zip64.starts_with(b"PK\x06\x06"));
    assert_eq!(detect_format(&empty_zip64, None), AssetFormat::ZipArchive);
    let parsed_empty = parse_zip_archive(&empty_zip64).expect("parse empty ZIP64");
    assert!(parsed_empty.is_zip64);
    assert_eq!(parsed_empty.total_entries, 0);
}

#[test]
fn regression_hardening_zip_eocd_backtrack_fstr_empty_key_and_detect_precedence() {
    // C2-N1: Valid ZIP whose comment contains a bogus PK\x05\x06 with invalid CD size (999_999)
    let mut fake_eocd = Vec::with_capacity(22);
    fake_eocd.extend_from_slice(b"PK\x05\x06");
    fake_eocd.extend_from_slice(&0u16.to_le_bytes());
    fake_eocd.extend_from_slice(&0u16.to_le_bytes());
    fake_eocd.extend_from_slice(&1u16.to_le_bytes());
    fake_eocd.extend_from_slice(&1u16.to_le_bytes());
    fake_eocd.extend_from_slice(&999_999u32.to_le_bytes()); // invalid CD size
    fake_eocd.extend_from_slice(&0u32.to_le_bytes());
    fake_eocd.extend_from_slice(&0u16.to_le_bytes()); // comment_len = 0 (matches tail!)

    let mut base_zip = build_synthetic_zip(
        &[SyntheticZipEntry {
            name: "Media/real.bxml",
            method: 0,
            general_purpose_flags: 0x0800,
            payload: b"DATA",
            uncompressed_size: 4,
            crc32: 0x1234_5678,
        }],
        "",
        false,
    )
    .expect("build base zip");
    // Patch real EOCD comment_len to include fake_eocd and append fake_eocd as archive comment.
    let len = base_zip.len();
    base_zip[len - 2..len].copy_from_slice(&(fake_eocd.len() as u16).to_le_bytes());
    base_zip.extend_from_slice(&fake_eocd);

    let parsed = parse_zip_archive(&base_zip)
        .expect("parse_zip_archive must backtrack past bogus fake EOCD in comment");
    assert_eq!(parsed.total_entries, 1);
    assert_eq!(parsed.entries[0].name, "Media/real.bxml");

    // R2-3 & C2-N2: FSTR round-trip preserves Some("") vs None cleanly across UTF-8 & UTF-16LE
    let mixed = StrTable {
        dialect: StrFormatKind::FstrUtf8,
        version: 1,
        entries: vec![
            StrEntry {
                key_hash: 1,
                key: Some(String::new()),
                value: "empty-key-value".into(),
            },
            StrEntry {
                key_hash: 2,
                key: None,
                value: "no-key-value".into(),
            },
            StrEntry {
                key_hash: 3,
                key: Some("real.key".into()),
                value: "real-value".into(),
            },
        ],
    };
    for enc in [StrEncoding::Utf8, StrEncoding::Utf16Le] {
        let encoded = mixed.to_bytes(enc).expect("encode mixed FSTR");
        let decoded = StrTable::from_bytes(&encoded).expect("decode mixed FSTR");
        assert_eq!(decoded.entries, mixed.entries);
    }

    // C2-N5: inspect_file vs inspect_bytes precedence on a .slt-named BXML file
    let tmp = tempfile::tempdir().expect("tempdir");
    let tricky_path = tmp.path().join("actually_bxml.slt");
    let bxml_bytes = BxmlDocument::new(BxmlNode::new("TrickyRoot"))
        .to_bytes()
        .expect("encode bxml");
    std::fs::write(&tricky_path, &bxml_bytes).expect("write tricky.slt");

    let by_bytes = inspect_bytes(&bxml_bytes, Some("actually_bxml.slt")).expect("inspect_bytes");
    let by_file = inspect_file(&tricky_path).expect("inspect_file");
    assert_eq!(by_file, by_bytes);
    assert!(matches!(by_file, AssetInspection::Bxml(_)));
}

#[test]
fn regression_hardening_slt_unregistered_vtab_and_readonly_wal_dir() {
    // C2-N3: Unregistered virtual table module must not fail inspection of other tables
    let tmp = tempfile::tempdir().expect("tempdir");
    let vtab_path = tmp.path().join("with_vtab.slt");
    {
        let conn = rusqlite::Connection::open(&vtab_path).expect("create vtab db");
        conn.execute_batch(
            r#"
            CREATE TABLE heroes (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
            INSERT INTO heroes VALUES (1, 'Sparrow');
            PRAGMA writable_schema = ON;
            INSERT INTO sqlite_schema(type, name, tbl_name, rootpage, sql)
                VALUES('table', 'v_missing', 'v_missing', 0, 'CREATE VIRTUAL TABLE v_missing USING nonexistent_mod(a, b)');
            PRAGMA writable_schema = OFF;
            "#,
        )
        .expect("seed vtab db");
    }
    let vtab_bytes = std::fs::read(&vtab_path).expect("read vtab db");
    let SltInspection::Sqlite3(schema) =
        inspect_slt_bytes(&vtab_bytes).expect("unregistered vtab must degrade gracefully")
    else {
        panic!("expected Sqlite3");
    };
    let heroes = schema
        .tables
        .iter()
        .find(|t| t.name == "heroes")
        .expect("heroes table");
    assert_eq!(heroes.row_count, Some(1));
    assert_eq!(heroes.columns.len(), 2);

    let v_missing = schema
        .tables
        .iter()
        .find(|t| t.name == "v_missing")
        .expect("v_missing virtual table recorded");
    assert!(v_missing.columns.is_empty());
    assert!(v_missing.indexes.is_empty());
    assert_eq!(v_missing.row_count, None);

    // C2-N4: WAL-mode .slt inside a read-only 0o555 directory falls back cleanly to immutable=1 URI
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        struct RestorePerms {
            dir: std::path::PathBuf,
            file: std::path::PathBuf,
        }
        impl Drop for RestorePerms {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o755));
                let _ =
                    std::fs::set_permissions(&self.file, std::fs::Permissions::from_mode(0o644));
            }
        }

        let ro_dir = tmp.path().join("readonly wal #dir");
        std::fs::create_dir(&ro_dir).expect("create ro_dir");
        let wal_db_path = ro_dir.join("game wal?1.slt");
        {
            let conn = rusqlite::Connection::open(&wal_db_path).expect("create wal db");
            conn.execute_batch(
                r#"
                PRAGMA journal_mode = WAL;
                CREATE TABLE quests (id INTEGER PRIMARY KEY, title TEXT NOT NULL);
                INSERT INTO quests VALUES (1, 'Guild Training');
                PRAGMA wal_checkpoint(TRUNCATE);
                "#,
            )
            .expect("seed wal db");
        }
        // Lock both file (0o444) and directory (0o555) so SQLite cannot create -shm for WAL mode.
        std::fs::set_permissions(&wal_db_path, std::fs::Permissions::from_mode(0o444))
            .expect("chmod file 0o444");
        std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555))
            .expect("chmod dir 0o555");
        let _guard = RestorePerms {
            dir: ro_dir.clone(),
            file: wal_db_path.clone(),
        };

        // Prove plain non-immutable read-only open fails on B-tree query without -shm creation perms.
        let plain_res = rusqlite::Connection::open_with_flags(
            &wal_db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .and_then(|c| {
            c.query_row("SELECT COUNT(*) FROM sqlite_schema;", [], |r| {
                r.get::<_, i64>(0)
            })
        });
        assert!(
            plain_res.is_err(),
            "plain read-only open on WAL DB in 0o555 dir should fail before immutable=1 fallback"
        );

        let SltInspection::Sqlite3(wal_schema) = inspect_slt_file(&wal_db_path)
            .expect("WAL DB in read-only directory must inspect via immutable=1 URI fallback")
        else {
            panic!("expected Sqlite3");
        };
        assert_eq!(wal_schema.tables.len(), 1);
        assert_eq!(wal_schema.tables[0].name, "quests");
        assert_eq!(wal_schema.tables[0].row_count, Some(1));
    }
}

// ---------------------------------------------------------------------------
// 10. Iteration 3 Regression Suite (I2-B1..B3, 1 KiB Tag Cap, F1, F2, F4, F5)
// ---------------------------------------------------------------------------

/// Deterministic xorshift64 ASCII stream (non-NUL, lowercase alphanumeric) for unique sliding slices.
fn deterministic_ascii_bytes(len: usize, mut state: u64) -> Vec<u8> {
    const ALPHABET: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.push(ALPHABET[(state % 36) as usize]);
    }
    out
}

/// Encodes a canonical 4CC tag into little-endian multi-char integer wire order (`'MatI'` -> `b"ItaM"`).
fn fourcc_wire_bytes(tag: [u8; 4], endian: Endianness) -> [u8; 4] {
    let raw = u32::from_be_bytes(tag);
    match endian {
        Endianness::Little => raw.to_le_bytes(),
        Endianness::Big => raw.to_be_bytes(),
    }
}

fn push_u16_endian(buf: &mut Vec<u8>, value: u16, endian: Endianness) {
    match endian {
        Endianness::Little => buf.extend_from_slice(&value.to_le_bytes()),
        Endianness::Big => buf.extend_from_slice(&value.to_be_bytes()),
    }
}

fn push_u32_endian(buf: &mut Vec<u8>, value: u32, endian: Endianness) {
    match endian {
        Endianness::Little => buf.extend_from_slice(&value.to_le_bytes()),
        Endianness::Big => buf.extend_from_slice(&value.to_be_bytes()),
    }
}

/// I2-B1 Mini variant (13,355 bytes):
/// 1 `MatI` blob with 1,024 `TRef` metadata entries, each referencing a unique sliding
/// 4,095-byte window across a 5,119-byte ASCII buffer (4.00 MiB cumulative metadata payload).
fn build_i2_b1_overlapping_tref_mini(endian: Endianness) -> Vec<u8> {
    let blob_count: u32 = 1;
    let meta_count: u16 = 1_024;
    let meta_offset: u32 = 20 + blob_count * 24; // 44
    let payload_base: u32 = meta_offset + u32::from(meta_count) * 8; // 8,236
    let payload_len: u32 = 5_119;
    let total_size: u32 = payload_base + payload_len; // 13,355

    let mut buf = Vec::with_capacity(total_size as usize);
    buf.extend_from_slice(&fourcc_wire_bytes(*b"Grub", endian));
    buf.extend_from_slice(&[1, 1, 0, 0]);
    push_u32_endian(&mut buf, payload_base, endian);
    push_u32_endian(&mut buf, total_size, endian);
    push_u32_endian(&mut buf, blob_count, endian);

    buf.extend_from_slice(&fourcc_wire_bytes(*b"MatI", endian));
    buf.extend_from_slice(&[1, 0]);
    push_u16_endian(&mut buf, meta_count, endian);
    push_u32_endian(&mut buf, meta_offset, endian);
    push_u32_endian(&mut buf, total_size, endian);
    push_u32_endian(&mut buf, 0, endian);
    push_u32_endian(&mut buf, 0, endian);

    for i in 0..u32::from(meta_count) {
        let entry_pos = meta_offset + i * 8;
        let rel_offset = ((payload_base + i) - entry_pos) as u16;
        let flags: u16 = 4_095u16 << 4;
        buf.extend_from_slice(&fourcc_wire_bytes(*b"TRef", endian));
        push_u16_endian(&mut buf, flags, endian);
        push_u16_endian(&mut buf, rel_offset, endian);
    }

    buf.extend_from_slice(&deterministic_ascii_bytes(
        payload_len as usize,
        0x1234_5678_9ABC_DEF0,
    ));
    assert_eq!(buf.len(), 13_355);
    buf
}

/// I2-B1 Full variant (638,473 bytes / 623.5 KiB):
/// 64 `MatI` blobs x 1,024 `TRef` metadata entries laid out in 11 groups so every 4,095-byte
/// `TRef` window is unique and fits in `u16` `rel_offset` (255.9 MiB cumulative payload).
fn build_i2_b1_overlapping_tref_full() -> Vec<u8> {
    let blob_count: u32 = 64;
    let meta_per_blob: u16 = 1_024;
    let groups: [usize; 11] = [6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 4];
    let payload_per_group: usize = 10_239;

    let meta_section_start: usize = 20 + (blob_count as usize) * 24;
    let mut cursor = meta_section_start;
    let mut blob_meta_offsets = Vec::with_capacity(blob_count as usize);
    let mut meta_section = Vec::with_capacity(638_473 - meta_section_start);

    for (g_idx, &g_blobs) in groups.iter().enumerate() {
        let g_start = cursor;
        let g_payload_base = g_start + g_blobs * usize::from(meta_per_blob) * 8;
        for b in 0..g_blobs {
            let table_off = g_start + b * usize::from(meta_per_blob) * 8;
            blob_meta_offsets.push(table_off as u32);
            for i in 0..usize::from(meta_per_blob) {
                let entry_pos = table_off + i * 8;
                let window_idx = b * usize::from(meta_per_blob) + i;
                let rel_offset = ((g_payload_base + window_idx) - entry_pos) as u16;
                let flags: u16 = 4_095u16 << 4;
                meta_section.extend_from_slice(&fourcc_wire_bytes(*b"TRef", Endianness::Little));
                meta_section.extend_from_slice(&flags.to_le_bytes());
                meta_section.extend_from_slice(&rel_offset.to_le_bytes());
            }
        }
        let seed =
            0xDEAD_BEEF_CAFE_BABEu64 ^ (g_idx as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        meta_section.extend_from_slice(&deterministic_ascii_bytes(payload_per_group, seed));
        cursor += g_blobs * usize::from(meta_per_blob) * 8 + payload_per_group;
    }

    let total_size = cursor as u32;
    let mut buf = Vec::with_capacity(cursor);
    buf.extend_from_slice(&GRUB_MAGIC_LE);
    buf.extend_from_slice(&[1, 1, 0, 0]);
    buf.extend_from_slice(&total_size.to_le_bytes());
    buf.extend_from_slice(&total_size.to_le_bytes());
    buf.extend_from_slice(&blob_count.to_le_bytes());
    for moff in blob_meta_offsets {
        buf.extend_from_slice(&fourcc_wire_bytes(*b"MatI", Endianness::Little));
        buf.extend_from_slice(&[1, 0]);
        buf.extend_from_slice(&meta_per_blob.to_le_bytes());
        buf.extend_from_slice(&moff.to_le_bytes());
        buf.extend_from_slice(&total_size.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
    }
    buf.extend_from_slice(&meta_section);
    assert_eq!(buf.len(), 638_473);
    buf
}

/// I2-B2 Shared-`"Name"` Metadata Payload Bomb (1,576,987 bytes / 1.50 MiB):
/// 65,536 blobs (`Modl`, `MatI`, or `TXCB`), each with `metadata_count = 1` pointing to the
/// exact same 8-byte `"Name"` entry (`meta_size = 4,095` bytes of `'A'`).
fn build_i2_b2_shared_name_grub(blob_tag: [u8; 4]) -> Vec<u8> {
    let blob_count: u32 = 65_536;
    let meta_offset: u32 = 20 + blob_count * 24;
    let total_size: u32 = meta_offset + 8 + 4_095;

    let mut buf = Vec::with_capacity(total_size as usize);
    buf.extend_from_slice(&GRUB_MAGIC_LE);
    buf.extend_from_slice(&[1, 1, 0, 0]);
    buf.extend_from_slice(&total_size.to_le_bytes());
    buf.extend_from_slice(&total_size.to_le_bytes());
    buf.extend_from_slice(&blob_count.to_le_bytes());

    let tag_le = fourcc_wire_bytes(blob_tag, Endianness::Little);
    for _ in 0..blob_count {
        buf.extend_from_slice(&tag_le);
        buf.extend_from_slice(&[1, 0]);
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&meta_offset.to_le_bytes());
        buf.extend_from_slice(&total_size.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
    }

    buf.extend_from_slice(&fourcc_wire_bytes(*b"Name", Endianness::Little));
    buf.extend_from_slice(&(4_095u16 << 4).to_le_bytes());
    buf.extend_from_slice(&8u16.to_le_bytes());
    buf.extend(std::iter::repeat_n(b'A', 4_095));
    assert_eq!(buf.len(), 1_576_987);
    buf
}

/// Builds a 4,136-byte DXBC container with 1,024 offsets all pointing to one 8-byte `"RDEF"` chunk
/// (or with `offset[1023] = 99_999` out-of-bounds when `corrupt_last = true`).
fn build_dxbc_1024_rdef(corrupt_last: bool) -> Vec<u8> {
    let mut dxbc = Vec::with_capacity(4_136);
    dxbc.extend_from_slice(b"DXBC");
    dxbc.extend_from_slice(&[0u8; 16]);
    dxbc.extend_from_slice(&1u32.to_le_bytes());
    dxbc.extend_from_slice(&4_136u32.to_le_bytes());
    dxbc.extend_from_slice(&1_024u32.to_le_bytes());
    for i in 0..1_024usize {
        let off: u32 = if corrupt_last && i == 1_023 {
            99_999
        } else {
            4_128
        };
        dxbc.extend_from_slice(&off.to_le_bytes());
    }
    dxbc.extend_from_slice(b"RDEF");
    dxbc.extend_from_slice(&0u32.to_le_bytes());
    assert_eq!(dxbc.len(), 4_136);
    dxbc
}

/// I2-B3 Variants 3A / 3B / 3D: 8,192 blobs referencing one shared DXBC at `data_offset = 196,628`.
fn build_i2_b3_shared_dxbc_grub(blob_tag: [u8; 4], vary_size: bool, corrupt_last: bool) -> Vec<u8> {
    let blob_count: u32 = 8_192;
    let dxbc_offset: u32 = 20 + blob_count * 24;
    let dxbc = build_dxbc_1024_rdef(corrupt_last);
    let extra_pad: u32 = if vary_size { blob_count - 1 } else { 0 };
    let total_size: u32 = dxbc_offset + (dxbc.len() as u32) + extra_pad;

    let mut buf = Vec::with_capacity(total_size as usize);
    buf.extend_from_slice(&GRUB_MAGIC_LE);
    buf.extend_from_slice(&[1, 1, 0, 0]);
    buf.extend_from_slice(&dxbc_offset.to_le_bytes());
    buf.extend_from_slice(&total_size.to_le_bytes());
    buf.extend_from_slice(&blob_count.to_le_bytes());

    let tag_le = fourcc_wire_bytes(blob_tag, Endianness::Little);
    for i in 0..blob_count {
        let dsz = (dxbc.len() as u32) + if vary_size { i } else { 0 };
        buf.extend_from_slice(&tag_le);
        buf.extend_from_slice(&[1, 0]);
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&dxbc_offset.to_le_bytes());
        buf.extend_from_slice(&dsz.to_le_bytes());
        buf.extend_from_slice(&dsz.to_le_bytes());
    }
    buf.extend_from_slice(&dxbc);
    buf.extend(std::iter::repeat_n(0u8, extra_pad as usize));
    buf
}

/// Builds a 5,216-byte buffer containing 3 overlapping valid DXBC headers at offsets `+0`, `+8`, `+16`.
fn build_three_way_overlapping_dxbc_block() -> Vec<u8> {
    const D0: usize = 5_216;
    const D1: u32 = 5_208;
    const D2: u32 = 5_200;
    const C0: u32 = 54;
    const C1: u32 = 248;
    const C2: u32 = 1_024;
    const VAL: u32 = 4_160;

    let mut block = vec![0u8; D0];
    block[0..4].copy_from_slice(b"DXBC");
    block[8..12].copy_from_slice(b"DXBC");
    block[16..20].copy_from_slice(b"DXBC");
    block[24..28].copy_from_slice(&(D0 as u32).to_le_bytes());
    block[28..32].copy_from_slice(&C0.to_le_bytes());
    block[32..36].copy_from_slice(&D1.to_le_bytes());
    block[36..40].copy_from_slice(&C1.to_le_bytes());
    block[40..44].copy_from_slice(&D2.to_le_bytes());
    block[44..48].copy_from_slice(&C2.to_le_bytes());
    for i in 0..(C2 as usize) {
        let pos = 48 + i * 4;
        block[pos..pos + 4].copy_from_slice(&VAL.to_le_bytes());
    }
    for pos in [
        VAL as usize,
        VAL as usize + 8,
        VAL as usize + 16,
        D2 as usize,
        D1 as usize,
    ] {
        block[pos..pos + 4].copy_from_slice(b"RDEF");
        block[pos + 4..pos + 8].copy_from_slice(&0u32.to_le_bytes());
    }
    block
}

/// I2-B3 Variant 3C-i (105,780 bytes): 20 x 3-way overlapping shifted-offset DXBC blocks.
fn build_i2_b3_shifted_triplet_dxbc_grub(triplet_count: usize) -> Vec<u8> {
    let block = build_three_way_overlapping_dxbc_block();
    let blob_count = triplet_count * 3;
    let data_start = 20 + blob_count * 24;
    let total_size = data_start + triplet_count * block.len();

    let mut buf = Vec::with_capacity(total_size);
    buf.extend_from_slice(&GRUB_MAGIC_LE);
    buf.extend_from_slice(&[1, 1, 0, 0]);
    buf.extend_from_slice(&(data_start as u32).to_le_bytes());
    buf.extend_from_slice(&(total_size as u32).to_le_bytes());
    buf.extend_from_slice(&(blob_count as u32).to_le_bytes());

    let tag_le = fourcc_wire_bytes(*b"SHDR", Endianness::Little);
    for t in 0..triplet_count {
        let base = data_start + t * block.len();
        for shift in [0usize, 8, 16] {
            let off = (base + shift) as u32;
            let sz = (block.len() - shift) as u32;
            buf.extend_from_slice(&tag_le);
            buf.extend_from_slice(&[1, 0]);
            buf.extend_from_slice(&0u16.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
            buf.extend_from_slice(&off.to_le_bytes());
            buf.extend_from_slice(&sz.to_le_bytes());
            buf.extend_from_slice(&sz.to_le_bytes());
        }
    }
    for _ in 0..triplet_count {
        buf.extend_from_slice(&block);
    }
    buf
}

/// I2-B3 Variant 3C-ii (199,324 bytes for `n_dxbc = 48`):
/// `n_dxbc` back-to-back overlapping-tail DXBC headers sharing one `"RDEF"` chunk at EOF.
fn build_i2_b3_overlapping_tail_dxbc_grub(n_dxbc: usize) -> Vec<u8> {
    const BLOCK_SZ: usize = 32 + 1_024 * 4;
    let data_start = 20 + n_dxbc * 24;
    let total_size = data_start + n_dxbc * BLOCK_SZ + 8;

    let mut buf = Vec::with_capacity(total_size);
    buf.extend_from_slice(&GRUB_MAGIC_LE);
    buf.extend_from_slice(&[1, 1, 0, 0]);
    buf.extend_from_slice(&(data_start as u32).to_le_bytes());
    buf.extend_from_slice(&(total_size as u32).to_le_bytes());
    buf.extend_from_slice(&(n_dxbc as u32).to_le_bytes());

    let tag_le = fourcc_wire_bytes(*b"SHDR", Endianness::Little);
    for k in 0..n_dxbc {
        let off = (data_start + k * BLOCK_SZ) as u32;
        let sz = (total_size - (off as usize)) as u32;
        buf.extend_from_slice(&tag_le);
        buf.extend_from_slice(&[1, 0]);
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&off.to_le_bytes());
        buf.extend_from_slice(&sz.to_le_bytes());
        buf.extend_from_slice(&sz.to_le_bytes());
    }
    for k in 0..n_dxbc {
        let off = data_start + k * BLOCK_SZ;
        let decl = (total_size - off) as u32;
        let chunk_rel = decl - 8;
        buf.extend_from_slice(b"DXBC");
        buf.extend_from_slice(&[0u8; 16]);
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&decl.to_le_bytes());
        buf.extend_from_slice(&1_024u32.to_le_bytes());
        for _ in 0..1_024 {
            buf.extend_from_slice(&chunk_rel.to_le_bytes());
        }
    }
    buf.extend_from_slice(b"RDEF");
    buf.extend_from_slice(&0u32.to_le_bytes());
    assert_eq!(buf.len(), total_size);
    buf
}

#[test]
fn regression_i3_b1_grub_overlapping_tref_metadata_payload_bomb_rejected() {
    use std::time::{Duration, Instant};

    // 1. Mini 13.0 KiB variant (LE & BE)
    for endian in [Endianness::Little, Endianness::Big] {
        let mini = build_i2_b1_overlapping_tref_mini(endian);
        assert_eq!(detect_format(&mini, None), AssetFormat::MaterialBin);

        let t0 = Instant::now();
        let err_mat = parse_materialbin(&mini)
            .expect_err("I2-B1 mini overlapping-TRef bomb must fail parse_materialbin");
        let err_insp = inspect_bytes(&mini, None)
            .expect_err("I2-B1 mini overlapping-TRef bomb must fail inspect_bytes");
        let err_mod = parse_modelbin(&mini)
            .expect_err("I2-B1 mini overlapping-TRef bomb must fail parse_modelbin");
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "I2-B1 mini took too long: {:?}",
            t0.elapsed()
        );
        for err in [err_mat, err_insp, err_mod] {
            assert!(
                matches!(
                    err,
                    FormatError::BoundsOverflow {
                        context: "grub.total_metadata_bytes",
                        ..
                    }
                ),
                "expected grub.total_metadata_bytes BoundsOverflow for I2-B1 mini, got {err:?}"
            );
        }
    }

    // 2. Full 623.5 KiB variant (518.0 MiB peak heap / 9.86s unfixed)
    let full = build_i2_b1_overlapping_tref_full();
    assert_eq!(detect_format(&full, None), AssetFormat::MaterialBin);

    let t0 = Instant::now();
    let err_mat = parse_materialbin(&full)
        .expect_err("I2-B1 full overlapping-TRef bomb must fail parse_materialbin");
    let err_insp = inspect_bytes(&full, None)
        .expect_err("I2-B1 full overlapping-TRef bomb must fail inspect_bytes");
    assert!(
        t0.elapsed() < Duration::from_secs(1),
        "I2-B1 full took too long: {:?}",
        t0.elapsed()
    );
    assert!(matches!(
        err_mat,
        FormatError::BoundsOverflow {
            context: "grub.total_metadata_bytes",
            ..
        }
    ));
    assert!(matches!(
        err_insp,
        FormatError::BoundsOverflow {
            context: "grub.total_metadata_bytes",
            ..
        }
    ));
}

#[test]
fn regression_i3_b2_grub_shared_name_metadata_payload_bomb_rejected() {
    use std::time::{Duration, Instant};

    // 1. Modl variant (1.50 MiB -> 275.4 MiB peak heap unfixed)
    let modl_bomb = build_i2_b2_shared_name_grub(*b"Modl");
    assert_eq!(detect_format(&modl_bomb, None), AssetFormat::ModelBin);

    let t0 = Instant::now();
    let err_mod =
        parse_modelbin(&modl_bomb).expect_err("I2-B2 shared-Name bomb must fail parse_modelbin");
    let err_mat = parse_materialbin(&modl_bomb)
        .expect_err("I2-B2 shared-Name bomb must fail parse_materialbin");
    let err_insp = inspect_bytes(&modl_bomb, None)
        .expect_err("I2-B2 shared-Name bomb must fail inspect_bytes");
    assert!(
        t0.elapsed() < Duration::from_secs(1),
        "I2-B2 Modl bomb took too long: {:?}",
        t0.elapsed()
    );
    for err in [err_mod, err_mat, err_insp] {
        assert!(
            matches!(
                err,
                FormatError::BoundsOverflow {
                    context: "grub.total_metadata_bytes",
                    ..
                }
            ),
            "expected grub.total_metadata_bytes BoundsOverflow for I2-B2 Modl, got {err:?}"
        );
    }

    // 2. MatI variant
    let mati_bomb = build_i2_b2_shared_name_grub(*b"MatI");
    assert_eq!(detect_format(&mati_bomb, None), AssetFormat::MaterialBin);

    let t1 = Instant::now();
    let err_mat2 =
        parse_materialbin(&mati_bomb).expect_err("I2-B2 MatI bomb must fail parse_materialbin");
    let err_insp2 =
        inspect_bytes(&mati_bomb, None).expect_err("I2-B2 MatI bomb must fail inspect_bytes");
    assert!(t1.elapsed() < Duration::from_secs(1));
    assert!(matches!(
        err_mat2,
        FormatError::BoundsOverflow {
            context: "grub.total_metadata_bytes",
            ..
        }
    ));
    assert!(matches!(
        err_insp2,
        FormatError::BoundsOverflow {
            context: "grub.total_metadata_bytes",
            ..
        }
    ));

    // 3. Sibling SwatchBin (TXCB) variant
    let txcb_bomb = build_i2_b2_shared_name_grub(*b"TXCB");
    assert_eq!(detect_format(&txcb_bomb, None), AssetFormat::SwatchBin);
    let err_sw =
        parse_swatchbin(&txcb_bomb, false).expect_err("I2-B2 TXCB bomb must fail parse_swatchbin");
    let err_sw_insp =
        inspect_bytes(&txcb_bomb, None).expect_err("I2-B2 TXCB bomb must fail inspect_bytes");
    assert!(matches!(
        err_sw,
        FormatError::BoundsOverflow {
            context: "grub.total_metadata_bytes",
            ..
        }
    ));
    assert!(matches!(
        err_sw_insp,
        FormatError::BoundsOverflow {
            context: "grub.total_metadata_bytes",
            ..
        }
    ));
}

#[test]
fn regression_i3_b3_grub_shared_and_shifted_dxbc_bombs_bounded() {
    use std::time::{Duration, Instant};

    // 3A. Exact Challenger 2 196.1 KiB shared-DXBC quadratic bomb (481.3 MiB churn / 5.59s unfixed)
    for blob_tag in [*b"SHDR", *b"DXBC"] {
        let shared = build_i2_b3_shared_dxbc_grub(blob_tag, false, false);
        assert_eq!(shared.len(), 200_764);
        assert_eq!(detect_format(&shared, None), AssetFormat::ShaderBin);

        let t0 = Instant::now();
        let sh = parse_shaderbin(&shared).expect("deduplicated shared DXBC must parse cleanly");
        let insp = inspect_bytes(&shared, None).expect("inspect_bytes on shared DXBC must succeed");
        let elapsed = t0.elapsed();
        assert!(
            elapsed < Duration::from_millis(500),
            "I2-B3 3A ({blob_tag:?}) exceeded 500ms budget: {elapsed:?}"
        );
        assert_eq!(sh.chunk_count, 8_192);
        assert!(!sh.has_dxil);
        assert_eq!(sh.has_dxbc_bytecode, blob_tag == *b"SHDR");
        assert!(matches!(insp, AssetInspection::ShaderBin(s) if s.chunk_count == 8_192));
    }

    // 3B. Varying `data_size = 4,136 + i` over trailing padding (defeats `(offset, len)` dedup)
    let varied = build_i2_b3_shared_dxbc_grub(*b"SHDR", true, false);
    assert_eq!(varied.len(), 208_955);
    assert_eq!(detect_format(&varied, None), AssetFormat::ShaderBin);

    let t1 = Instant::now();
    let sh_v = parse_shaderbin(&varied).expect("varying-size shared DXBC must parse fast");
    let insp_v = inspect_bytes(&varied, None).expect("inspect_bytes varying-size DXBC");
    assert!(
        t1.elapsed() < Duration::from_millis(500),
        "I2-B3 3B varying-size DXBC exceeded 500ms budget: {:?}",
        t1.elapsed()
    );
    assert_eq!(sh_v.chunk_count, 8_192);
    assert!(matches!(insp_v, AssetInspection::ShaderBin(_)));

    // 3C-i. 3-way overlapping shifted-offset DXBC headers (+0/+8/+16) across 60 distinct offsets
    let triplet_bomb = build_i2_b3_shifted_triplet_dxbc_grub(20);
    assert_eq!(triplet_bomb.len(), 105_780);
    assert_eq!(detect_format(&triplet_bomb, None), AssetFormat::ShaderBin);

    let t2 = Instant::now();
    let err_t = parse_shaderbin(&triplet_bomb).expect_err(
        "I2-B3 3C-i shifted overlapping DXBC triplets must hit cumulative chunk budget",
    );
    let err_t_insp =
        inspect_bytes(&triplet_bomb, None).expect_err("I2-B3 3C-i inspect_bytes must reject");
    assert!(t2.elapsed() < Duration::from_millis(500));
    assert!(matches!(
        err_t,
        FormatError::BoundsOverflow {
            context: "shaderbin.grub.inner_dxbc_chunks",
            ..
        }
    ));
    assert!(matches!(
        err_t_insp,
        FormatError::BoundsOverflow {
            context: "shaderbin.grub.inner_dxbc_chunks",
            ..
        }
    ));

    // 3C-ii. 48 back-to-back overlapping-tail DXBC headers across 48 distinct offsets
    let tail_bomb = build_i2_b3_overlapping_tail_dxbc_grub(48);
    assert_eq!(tail_bomb.len(), 199_324);
    assert_eq!(detect_format(&tail_bomb, None), AssetFormat::ShaderBin);

    let t3 = Instant::now();
    let err_tail = parse_shaderbin(&tail_bomb)
        .expect_err("I2-B3 3C-ii 48 overlapping-tail DXBCs must hit cumulative chunk budget");
    let err_tail_insp =
        inspect_bytes(&tail_bomb, None).expect_err("I2-B3 3C-ii inspect_bytes must reject");
    assert!(t3.elapsed() < Duration::from_millis(500));
    assert!(matches!(
        err_tail,
        FormatError::BoundsOverflow {
            context: "shaderbin.grub.inner_dxbc_chunks",
            ..
        }
    ));
    assert!(matches!(
        err_tail_insp,
        FormatError::BoundsOverflow {
            context: "shaderbin.grub.inner_dxbc_chunks",
            ..
        }
    ));

    // 3D. Corrupt-at-last-chunk shared DXBC (defeats `insert-only-on-Ok` dedup bug)
    let corrupt_last = build_i2_b3_shared_dxbc_grub(*b"DXBC", false, true);
    assert_eq!(corrupt_last.len(), 200_764);
    let t4 = Instant::now();
    let sh_c = parse_shaderbin(&corrupt_last)
        .expect("corrupt-at-last-chunk inner DXBC must be skipped once without quadratic rescan");
    let _ = inspect_bytes(&corrupt_last, None).expect("inspect_bytes corrupt-last DXBC");
    assert!(
        t4.elapsed() < Duration::from_millis(500),
        "I2-B3 3D corrupt-at-last-chunk exceeded 500ms budget: {:?}",
        t4.elapsed()
    );
    assert_eq!(sh_c.chunk_count, 8_192);
    assert!(!sh_c.has_dxil && !sh_c.has_dxbc_bytecode);

    // 3E. Correctness: truncated earlier blobs (16B and 36B) at offset X must NOT poison
    // `seen_dxbc_offsets` for a subsequent full valid `DXIL`-bearing DXBC blob at offset X.
    let valid_dxil =
        encode_dxbc_container(&[(*b"RDEF", &[0u8; 8]), (*b"DXIL", &[0x44, 0x58, 0x49, 0x4C])])
            .expect("encode valid DXIL DXBC");
    let data_off: u32 = 20 + 3 * 24; // 92
    let total_sz: u32 = data_off + (valid_dxil.len() as u32);
    let mut shadow = Vec::with_capacity(total_sz as usize);
    shadow.extend_from_slice(&GRUB_MAGIC_LE);
    shadow.extend_from_slice(&[1, 1, 0, 0]);
    shadow.extend_from_slice(&data_off.to_le_bytes());
    shadow.extend_from_slice(&total_sz.to_le_bytes());
    shadow.extend_from_slice(&3u32.to_le_bytes());
    for slice_len in [16u32, 36u32, valid_dxil.len() as u32] {
        shadow.extend_from_slice(&fourcc_wire_bytes(*b"DXBC", Endianness::Little));
        shadow.extend_from_slice(&[1, 0]);
        shadow.extend_from_slice(&0u16.to_le_bytes());
        shadow.extend_from_slice(&0u32.to_le_bytes());
        shadow.extend_from_slice(&data_off.to_le_bytes());
        shadow.extend_from_slice(&slice_len.to_le_bytes());
        shadow.extend_from_slice(&slice_len.to_le_bytes());
    }
    shadow.extend_from_slice(&valid_dxil);

    let sh_shadow = parse_shaderbin(&shadow).expect("truncated-then-valid alias must succeed");
    assert_eq!(sh_shadow.chunk_count, 3);
    assert!(
        sh_shadow.has_dxil,
        "truncated earlier blobs at same data_offset must not shadow valid DXIL scan"
    );
}

#[test]
fn valid_multi_blob_multi_shader_and_multi_tref_grub_bundles_have_zero_false_positives() {
    // 1. Valid 128-blob .modelbin (LE & BE) with realistic Name + Meta entries
    let known_tags = [
        *b"Modl", *b"Skel", *b"Mrph", *b"Skin", *b"Mesh", *b"VLay", *b"VerB", *b"IndB", *b"MatI",
        *b"MBuf",
    ];
    for endian in [Endianness::Little, Endianness::Big] {
        let mut mb = GrubBundleBuilder::new_v1_1(endian);
        for i in 0..128usize {
            let name = format!("albion_lod0_part_{i:03}\0");
            let tag = known_tags[i % known_tags.len()];
            mb.add_blob(
                tag,
                1,
                0,
                vec![(i & 0xFF) as u8; 32],
                &[(*b"Name", 0, name.as_bytes()), (*b"Meta", 1, b"ok")],
            );
        }
        let bytes = mb.build().expect("build 128-blob modelbin");
        assert_eq!(detect_format(&bytes, None), AssetFormat::ModelBin);
        let summary = parse_modelbin(&bytes).expect("parse 128-blob modelbin");
        assert_eq!(summary.chunks.len(), 128);
        assert_eq!(summary.unknown_tag_count, 0);
        assert_eq!(
            summary.chunks[0].name.as_deref(),
            Some("albion_lod0_part_000")
        );
        assert_eq!(
            summary.chunks[127].name.as_deref(),
            Some("albion_lod0_part_127")
        );
        assert!(matches!(
            inspect_bytes(&bytes, None).expect("inspect 128-blob modelbin"),
            AssetInspection::ModelBin(s) if s.chunks.len() == 128
        ));
    }

    // 2. Valid 32-blob x 16-TRef .materialbin (512 TRefs + 32 Names, intentional shared normal map)
    let mut mat_builder = GrubBundleBuilder::new_v1_1(Endianness::Little);
    let shared_nrm = b"Media/Textures/shared_detail_nrm.swatchbin\0";
    for m in 0..32usize {
        let mat_name = format!("albion_armor_mat_{m:02}\0");
        let tex_paths: Vec<String> = (0..15)
            .map(|t| format!("Media/Textures/armor_{m:02}_slot_{t:02}.swatchbin\0"))
            .collect();
        let mut metas: Vec<([u8; 4], u8, &[u8])> = Vec::with_capacity(17);
        metas.push((*b"Name", 0, mat_name.as_bytes()));
        metas.push((*b"TRef", 0, shared_nrm));
        for p in &tex_paths {
            metas.push((*b"TRef", 0, p.as_bytes()));
        }
        mat_builder.add_blob(*b"MatI", 1, 0, vec![0xAA; 16], &metas);
    }
    let mat_bytes = mat_builder
        .build()
        .expect("build 32-blob multi-TRef materialbin");
    assert_eq!(detect_format(&mat_bytes, None), AssetFormat::MaterialBin);
    let mat_summary = parse_materialbin(&mat_bytes).expect("parse multi-TRef materialbin");
    assert_eq!(mat_summary.chunk_count, 32);
    assert_eq!(mat_summary.resource_paths.len(), 513);
    assert_eq!(mat_summary.resource_paths[0], "albion_armor_mat_00");
    assert_eq!(
        mat_summary.resource_paths[1],
        "Media/Textures/shared_detail_nrm.swatchbin"
    );
    assert!(matches!(
        inspect_bytes(&mat_bytes, None).expect("inspect multi-TRef materialbin"),
        AssetInspection::MaterialBin(s) if s.resource_paths.len() == 513
    ));

    // 2b. Legitimate small shared metadata table (4 MatI blobs sharing 2 TRef entries)
    let t1 = b"tex/shared_albedo.swatchbin\0";
    let t2 = b"tex/shared_rough.swatchbin\0";
    let moff: u32 = 20 + 4 * 24;
    let p0: u32 = moff + 16;
    let p1: u32 = p0 + (t1.len() as u32);
    let total_small: u32 = p1 + (t2.len() as u32);
    let mut shared_ok = Vec::with_capacity(total_small as usize);
    shared_ok.extend_from_slice(&GRUB_MAGIC_LE);
    shared_ok.extend_from_slice(&[1, 1, 0, 0]);
    shared_ok.extend_from_slice(&total_small.to_le_bytes());
    shared_ok.extend_from_slice(&total_small.to_le_bytes());
    shared_ok.extend_from_slice(&4u32.to_le_bytes());
    for _ in 0..4 {
        shared_ok.extend_from_slice(&fourcc_wire_bytes(*b"MatI", Endianness::Little));
        shared_ok.extend_from_slice(&[1, 0]);
        shared_ok.extend_from_slice(&2u16.to_le_bytes());
        shared_ok.extend_from_slice(&moff.to_le_bytes());
        shared_ok.extend_from_slice(&total_small.to_le_bytes());
        shared_ok.extend_from_slice(&0u32.to_le_bytes());
        shared_ok.extend_from_slice(&0u32.to_le_bytes());
    }
    shared_ok.extend_from_slice(&fourcc_wire_bytes(*b"TRef", Endianness::Little));
    shared_ok.extend_from_slice(&((t1.len() as u16) << 4).to_le_bytes());
    shared_ok.extend_from_slice(&((p0 - moff) as u16).to_le_bytes());
    shared_ok.extend_from_slice(&fourcc_wire_bytes(*b"TRef", Endianness::Little));
    shared_ok.extend_from_slice(&((t2.len() as u16) << 4).to_le_bytes());
    shared_ok.extend_from_slice(&((p1 - (moff + 8)) as u16).to_le_bytes());
    shared_ok.extend_from_slice(t1);
    shared_ok.extend_from_slice(t2);
    let shared_mat = parse_materialbin(&shared_ok)
        .expect("small legitimate shared metadata table must not trigger false positive");
    assert_eq!(shared_mat.chunk_count, 4);
    assert_eq!(
        shared_mat.resource_paths,
        vec!["tex/shared_albedo.swatchbin", "tex/shared_rough.swatchbin"]
    );

    // 3. Valid 20-blob .shaderbin: 16 distinct DXBCs (8 SHEX + 8 DXIL) + 4 deduplicated aliases
    let mut distinct_shaders = Vec::with_capacity(16);
    for idx in 0..16usize {
        let payload = [idx as u8; 16];
        let bytecode_tag = if idx < 8 { *b"SHEX" } else { *b"DXIL" };
        let dxbc = encode_dxbc_container(&[
            (*b"RDEF", &[0u8; 12]),
            (*b"ISGN", &[1u8; 8]),
            (*b"OSGN", &[2u8; 8]),
            (bytecode_tag, &payload),
        ])
        .expect("encode shader variant");
        distinct_shaders.push(dxbc);
    }
    let total_blobs = 20usize;
    let data_base = 20 + total_blobs * 24;
    let mut shader_offsets = Vec::with_capacity(16);
    let mut shader_data = Vec::new();
    for s in &distinct_shaders {
        shader_offsets.push((data_base + shader_data.len(), s.len()));
        shader_data.extend_from_slice(s);
    }
    let sh_total = (data_base + shader_data.len()) as u32;
    let mut sh_buf = Vec::with_capacity(sh_total as usize);
    sh_buf.extend_from_slice(&GRUB_MAGIC_LE);
    sh_buf.extend_from_slice(&[1, 1, 0, 0]);
    sh_buf.extend_from_slice(&(data_base as u32).to_le_bytes());
    sh_buf.extend_from_slice(&sh_total.to_le_bytes());
    sh_buf.extend_from_slice(&(total_blobs as u32).to_le_bytes());
    for i in 0..total_blobs {
        let target = match i {
            0..=15 => i,
            16 => 0,
            17 => 1,
            18 => 8,
            _ => 9,
        };
        let (off, sz) = shader_offsets[target];
        sh_buf.extend_from_slice(&fourcc_wire_bytes(*b"DXBC", Endianness::Little));
        sh_buf.extend_from_slice(&[1, 0]);
        sh_buf.extend_from_slice(&0u16.to_le_bytes());
        sh_buf.extend_from_slice(&0u32.to_le_bytes());
        sh_buf.extend_from_slice(&(off as u32).to_le_bytes());
        sh_buf.extend_from_slice(&(sz as u32).to_le_bytes());
        sh_buf.extend_from_slice(&(sz as u32).to_le_bytes());
    }
    sh_buf.extend_from_slice(&shader_data);

    assert_eq!(detect_format(&sh_buf, None), AssetFormat::ShaderBin);
    let sh_valid = parse_shaderbin(&sh_buf).expect("valid multi-shader bundle must parse");
    assert_eq!(sh_valid.chunk_count, 20);
    assert!(sh_valid.has_dxil);
    assert!(sh_valid.has_dxbc_bytecode);
    assert!(matches!(
        inspect_bytes(&sh_buf, None).expect("inspect valid multi-shader bundle"),
        AssetInspection::ShaderBin(s) if s.chunk_count == 20 && s.has_dxil && s.has_dxbc_bytecode
    ));
}

#[test]
fn regression_i3_grub_small_input_metadata_count_floor_tightened() {
    // 1 KiB (1,024-byte) 'Grub' bundle with 8 blobs sharing one 100-entry zero-byte metadata table:
    // total_metadata = 800, total_metadata_bytes = 0.
    // Under the old 4,096 floor this succeeded (240x heap amplification on 1 KiB);
    // under the tightened floor (bytes.len() / 4 = 256) it is rejected cleanly!
    let blob_count: u32 = 8;
    let meta_per_blob: u16 = 100;
    let meta_offset: u32 = 20 + blob_count * 24; // 212
    let total_size: u32 = 1_024;
    assert!(meta_offset + u32::from(meta_per_blob) * 8 <= total_size);

    let mut buf = Vec::with_capacity(total_size as usize);
    buf.extend_from_slice(&GRUB_MAGIC_LE);
    buf.extend_from_slice(&[1, 1, 0, 0]);
    buf.extend_from_slice(&total_size.to_le_bytes());
    buf.extend_from_slice(&total_size.to_le_bytes());
    buf.extend_from_slice(&blob_count.to_le_bytes());

    let modl_le = fourcc_wire_bytes(*b"Modl", Endianness::Little);
    for _ in 0..blob_count {
        buf.extend_from_slice(&modl_le);
        buf.extend_from_slice(&[1, 0]);
        buf.extend_from_slice(&meta_per_blob.to_le_bytes());
        buf.extend_from_slice(&meta_offset.to_le_bytes());
        buf.extend_from_slice(&total_size.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
    }
    // 100 metadata entries with meta_size = 0 (flags = 0, rel_offset = 0)
    for _ in 0..meta_per_blob {
        buf.extend_from_slice(&[0x01, 0xFF, 0xFE, 0x02]);
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
    }
    buf.resize(total_size as usize, 0);

    let err = parse_modelbin(&buf)
        .expect_err("1 KiB zero-byte metadata tag amplification must hit grub.total_metadata cap");
    assert!(
        matches!(
            err,
            FormatError::BoundsOverflow {
                context: "grub.total_metadata",
                ..
            }
        ),
        "expected grub.total_metadata BoundsOverflow, got {err:?}"
    );
}

/// Builds a 4,096-byte SQLite 3 interior table B-tree page (`0x05`) with `fanout` cells
/// (`fanout <= 127` for 1-byte varint keys `1..=fanout`), where every cell and the right-most
/// child pointer all reference `next_page` (forming an acyclic exponential DAG).
fn write_sqlite_interior_table_dag_page(
    page: &mut [u8],
    header_offset: usize,
    fanout: u16,
    next_page: u32,
) {
    assert_eq!(page.len(), 4_096);
    assert!(fanout <= 127);
    let cell_size = 5usize; // 4-byte child page + 1-byte varint rowid
    let cell_area_len = usize::from(fanout) * cell_size;
    let cell_content_start = 4_096 - cell_area_len;
    assert!(header_offset + 12 + usize::from(fanout) * 2 <= cell_content_start);

    // Clear page region after any DB header.
    page[header_offset..].fill(0);
    // 12-byte interior table B-tree header.
    page[header_offset] = 0x05;
    page[header_offset + 3..header_offset + 5].copy_from_slice(&fanout.to_be_bytes());
    page[header_offset + 5..header_offset + 7]
        .copy_from_slice(&(cell_content_start as u16).to_be_bytes());
    page[header_offset + 8..header_offset + 12].copy_from_slice(&next_page.to_be_bytes());

    let ptr_base = header_offset + 12;
    for i in 0..usize::from(fanout) {
        let cell_pos = cell_content_start + i * cell_size;
        page[ptr_base + i * 2..ptr_base + i * 2 + 2]
            .copy_from_slice(&(cell_pos as u16).to_be_bytes());
        page[cell_pos..cell_pos + 4].copy_from_slice(&next_page.to_be_bytes());
        page[cell_pos + 4] = (i + 1) as u8;
    }
}

#[test]
fn regression_i3_slt_btree_dag_query_budget_and_posix_backslash_uri() {
    use std::time::{Duration, Instant};

    let tmp = tempfile::tempdir().expect("tempdir");
    let seed_path = tmp.path().join("seed_dag.slt");
    {
        let conn = rusqlite::Connection::open(&seed_path).expect("create seed sqlite db");
        conn.execute_batch(
            r#"
            PRAGMA page_size = 4096;
            CREATE TABLE t (x INTEGER);
            INSERT INTO t VALUES (42);
            "#,
        )
        .expect("seed sqlite db");
    }
    let seed = std::fs::read(&seed_path).expect("read seed sqlite db");
    assert_eq!(seed.len(), 2 * 4_096, "expected 2-page 4096B SQLite DB");

    // F1a: User-table B-tree exponential DAG (10 pages = 40 KiB, 2->3->...->10, fanout 100 -> 101^8 visits).
    // Without SELECT COUNT(*), 1 + progress_handler, SQLite OP_Count hangs indefinitely!
    let mut table_dag = vec![0u8; 10 * 4_096];
    table_dag[0..4_096].copy_from_slice(&seed[0..4_096]);
    table_dag[28..32].copy_from_slice(&10u32.to_be_bytes()); // database size in pages
                                                             // Move original valid leaf table page (page 2) to page 10.
    table_dag[9 * 4_096..10 * 4_096].copy_from_slice(&seed[4_096..2 * 4_096]);
    for page_no in 2u32..=9u32 {
        let start = ((page_no - 1) as usize) * 4_096;
        write_sqlite_interior_table_dag_page(
            &mut table_dag[start..start + 4_096],
            0,
            100,
            page_no + 1,
        );
    }

    let t0 = Instant::now();
    let err_table = inspect_slt_bytes(&table_dag)
        .expect_err("user-table B-tree DAG must abort via progress_handler budget");
    let elapsed_table = t0.elapsed();
    assert!(
        elapsed_table < Duration::from_secs(1),
        "F1a user-table B-tree DAG took too long: {elapsed_table:?}"
    );
    assert!(
        matches!(
            err_table,
            FormatError::BoundsOverflow {
                context: "slt.query_budget",
                ..
            }
        ),
        "expected slt.query_budget BoundsOverflow for user-table DAG, got {err_table:?}"
    );

    // F1b: sqlite_schema (Page 1) B-tree exponential DAG (6 pages = 24 KiB, 1->2->3->4->5->6, fanout 60).
    let mut schema_dag = vec![0u8; 6 * 4_096];
    schema_dag[0..100].copy_from_slice(&seed[0..100]);
    schema_dag[28..32].copy_from_slice(&6u32.to_be_bytes());
    // Copy Page 1's valid sqlite_schema leaf B-tree onto Page 6 (shifting pointers by 0 since
    // cell content sits at the end of the 4096-byte page; only the leaf header moves from 100 to 0).
    let leaf_cell_count = u16::from_be_bytes([seed[103], seed[104]]);
    let leaf_content_start = u16::from_be_bytes([seed[105], seed[106]]) as usize;
    let p6 = &mut schema_dag[5 * 4_096..6 * 4_096];
    p6[0..8].copy_from_slice(&seed[100..108]);
    let ptrs_len = usize::from(leaf_cell_count) * 2;
    p6[8..8 + ptrs_len].copy_from_slice(&seed[108..108 + ptrs_len]);
    p6[leaf_content_start..4_096].copy_from_slice(&seed[leaf_content_start..4_096]);
    // Turn Page 1 (offset 100) and Pages 2..=5 (offset 0) into interior DAG nodes.
    write_sqlite_interior_table_dag_page(&mut schema_dag[0..4_096], 100, 60, 2);
    for page_no in 2u32..=5u32 {
        let start = ((page_no - 1) as usize) * 4_096;
        write_sqlite_interior_table_dag_page(
            &mut schema_dag[start..start + 4_096],
            0,
            60,
            page_no + 1,
        );
    }

    let t1 = Instant::now();
    let err_schema = inspect_slt_bytes(&schema_dag)
        .expect_err("sqlite_schema Page 1 B-tree DAG must abort via progress_handler budget");
    let elapsed_schema = t1.elapsed();
    assert!(
        elapsed_schema < Duration::from_secs(1),
        "F1b sqlite_schema DAG took too long: {elapsed_schema:?}"
    );
    assert!(
        matches!(
            err_schema,
            FormatError::BoundsOverflow {
                context: "slt.query_budget",
                ..
            }
        ),
        "expected slt.query_budget BoundsOverflow for sqlite_schema DAG, got {err_schema:?}"
    );

    // F4: POSIX filename containing a literal backslash in a read-only 0o555 WAL directory
    // must percent-encode `\` as `%5C` instead of rewriting it to `/`.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        struct RestorePerms {
            dir: std::path::PathBuf,
            file: std::path::PathBuf,
        }
        impl Drop for RestorePerms {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o755));
                let _ =
                    std::fs::set_permissions(&self.file, std::fs::Permissions::from_mode(0o644));
            }
        }

        let ro_dir = tmp.path().join("ro_backslash_dir");
        std::fs::create_dir(&ro_dir).expect("create ro_backslash_dir");
        let backslash_db = ro_dir.join(r"game\wal?1.slt");
        {
            let conn = rusqlite::Connection::open(&backslash_db).expect("create backslash wal db");
            conn.execute_batch(
                r#"
                PRAGMA journal_mode = WAL;
                CREATE TABLE lore (id INTEGER PRIMARY KEY, body TEXT NOT NULL);
                INSERT INTO lore VALUES (1, 'Bowerstone');
                PRAGMA wal_checkpoint(TRUNCATE);
                "#,
            )
            .expect("seed backslash wal db");
        }
        std::fs::set_permissions(&backslash_db, std::fs::Permissions::from_mode(0o444))
            .expect("chmod file 0o444");
        std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555))
            .expect("chmod dir 0o555");
        let _guard = RestorePerms {
            dir: ro_dir.clone(),
            file: backslash_db.clone(),
        };

        let plain_res = rusqlite::Connection::open_with_flags(
            &backslash_db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .and_then(|c| {
            c.query_row("SELECT COUNT(*) FROM sqlite_schema;", [], |r| {
                r.get::<_, i64>(0)
            })
        });
        assert!(
            plain_res.is_err(),
            "plain non-immutable open on WAL DB in 0o555 dir must fail before immutable=1 fallback"
        );

        let SltInspection::Sqlite3(schema) = inspect_slt_file(&backslash_db)
            .expect("POSIX filename with literal backslash must inspect via %5C immutable=1 URI")
        else {
            panic!("expected Sqlite3");
        };
        assert_eq!(schema.tables.len(), 1);
        assert_eq!(schema.tables[0].name, "lore");
        assert_eq!(schema.tables[0].row_count, Some(1));
    }
}

#[test]
fn regression_i3_zip_16_eocd_cumulative_cd_scan_budget_bounded() {
    use std::time::{Duration, Instant};

    // F2: 2,200 valid 46-byte Central Directory entries + 1 failing entry at the end, followed
    // by 16 consecutive EOCDs with 46*k-shifted cd_offset (defeating naive (offset, size) dedup).
    let valid_entries = 2_200usize;
    let total_cd_entries = valid_entries + 1;
    let mut buf = Vec::with_capacity(total_cd_entries * 46 + 16 * 22);

    let mut valid_cd_entry = [0u8; 46];
    valid_cd_entry[0..4].copy_from_slice(&ZIP_CD_HEADER_SIG);
    for _ in 0..valid_entries {
        buf.extend_from_slice(&valid_cd_entry);
    }
    // Entry #2,200 fails Central Directory signature check at the very end of the CD.
    let mut bad_cd_entry = [0u8; 46];
    bad_cd_entry[0..4].copy_from_slice(b"BAD!");
    buf.extend_from_slice(&bad_cd_entry);

    // Append 16 consecutive 22-byte EOCD records (each satisfying pos + 22 + comment_len == buf.len()).
    for k in 0..16usize {
        let entries_k = (total_cd_entries - k) as u16;
        let cd_size_k = ((total_cd_entries - k) * 46) as u32;
        let cd_offset_k = (k * 46) as u32;
        let comment_len_k = ((15 - k) * 22) as u16;

        buf.extend_from_slice(&ZIP_EOCD_SIG);
        buf.extend_from_slice(&0u16.to_le_bytes()); // disk_no
        buf.extend_from_slice(&0u16.to_le_bytes()); // cd_start_disk
        buf.extend_from_slice(&entries_k.to_le_bytes()); // entries_on_disk
        buf.extend_from_slice(&entries_k.to_le_bytes()); // total_entries
        buf.extend_from_slice(&cd_size_k.to_le_bytes());
        buf.extend_from_slice(&cd_offset_k.to_le_bytes());
        buf.extend_from_slice(&comment_len_k.to_le_bytes());
    }

    let t0 = Instant::now();
    let err = parse_zip_archive(&buf)
        .expect_err("16-EOCD failing-CD backtracking bomb must trip zip.scanned_cd_entries");
    assert!(
        t0.elapsed() < Duration::from_millis(500),
        "F2 16-EOCD ZIP bomb took too long: {:?}",
        t0.elapsed()
    );
    assert!(
        matches!(
            err,
            FormatError::BoundsOverflow {
                context: "zip.scanned_cd_entries",
                ..
            }
        ),
        "expected zip.scanned_cd_entries BoundsOverflow, got {err:?}"
    );
}

#[test]
fn regression_i3_detect_mixed_case_and_truncated_grub_peek() {
    // F5: Zero-allocation case-insensitive extension matching.
    assert_eq!(
        detect_format(&[0xDE, 0xAD, 0xBE, 0xEF], Some("DATA/GAME.SLT")),
        AssetFormat::SltEncryptedTfit
    );
    assert_eq!(
        detect_format(&[0u8; 24], Some("TEXTURES/HERO.PB")),
        AssetFormat::SwatchBin
    );
    assert_eq!(
        detect_format(&[0u8; 8], Some("ARCHIVE.MINIZIP")),
        AssetFormat::MiniZip
    );

    // Partial truncated 'Grub' header: claims 10 blobs, truncated after blob 0 (`MatI` / `TXCB` / `SHDR`).
    // Stack-allocated peek_grub_tags preserves already-read tags instead of discarding them.
    for (tag, expected) in [
        (*b"MatI", AssetFormat::MaterialBin),
        (*b"TXCB", AssetFormat::SwatchBin),
        (*b"SHDR", AssetFormat::ShaderBin),
    ] {
        let mut trunc_grub = Vec::new();
        trunc_grub.extend_from_slice(&GRUB_MAGIC_LE);
        trunc_grub.extend_from_slice(&[1, 1, 0, 0]);
        trunc_grub.extend_from_slice(&0u32.to_le_bytes());
        trunc_grub.extend_from_slice(&0u32.to_le_bytes());
        trunc_grub.extend_from_slice(&10u32.to_le_bytes()); // declares 10 blobs
        trunc_grub.extend_from_slice(&fourcc_wire_bytes(tag, Endianness::Little)); // only 4 bytes of blob 0 present!
        assert_eq!(
            detect_format(&trunc_grub, None),
            expected,
            "partial truncated Grub peek must preserve tag {tag:?}"
        );
    }

    // Mixed-case extension hint on tagless Grub header.
    let mut empty_grub = Vec::new();
    empty_grub.extend_from_slice(&GRUB_MAGIC_LE);
    empty_grub.extend_from_slice(&[1, 1, 0, 0]);
    empty_grub.extend_from_slice(&20u32.to_le_bytes());
    empty_grub.extend_from_slice(&20u32.to_le_bytes());
    empty_grub.extend_from_slice(&0u32.to_le_bytes());
    assert_eq!(
        detect_format(&empty_grub, Some("SHADER.SHADERBIN")),
        AssetFormat::ShaderBin
    );
    assert_eq!(
        detect_format(&empty_grub, Some("MAT.MATERIALBIN")),
        AssetFormat::MaterialBin
    );
    assert_eq!(
        detect_format(&empty_grub, Some("TEX.SWATCHBIN")),
        AssetFormat::SwatchBin
    );
}

// ---------------------------------------------------------------------------
// 11. Iteration 4 Regression Tests (C1-I3-B1, C1-I3-B2, I3-B1, I3-B2, I3-B3)
// ---------------------------------------------------------------------------

fn push_sqlite_varint(out: &mut Vec<u8>, val: u64) {
    if val <= 0x7F {
        out.push(val as u8);
    } else if val <= 0x3FFF {
        out.push(((val >> 7) as u8) | 0x80);
        out.push((val & 0x7F) as u8);
    } else if val <= 0x1F_FFFF {
        out.push(((val >> 14) as u8) | 0x80);
        out.push((((val >> 7) & 0x7F) as u8) | 0x80);
        out.push((val & 0x7F) as u8);
    } else {
        out.push(((val >> 21) as u8) | 0x80);
        out.push((((val >> 14) & 0x7F) as u8) | 0x80);
        out.push((((val >> 7) & 0x7F) as u8) | 0x80);
        out.push((val & 0x7F) as u8);
    }
}

fn encode_sqlite_schema_record(
    entry_type: &str,
    name: &str,
    tbl_name: &str,
    rootpage: u8,
    sql: Option<&str>,
) -> Vec<u8> {
    let mut serials = Vec::new();
    push_sqlite_varint(&mut serials, (entry_type.len() as u64) * 2 + 13);
    push_sqlite_varint(&mut serials, (name.len() as u64) * 2 + 13);
    push_sqlite_varint(&mut serials, (tbl_name.len() as u64) * 2 + 13);
    if rootpage == 0 {
        push_sqlite_varint(&mut serials, 8); // integer 0
    } else {
        push_sqlite_varint(&mut serials, 1); // 1-byte signed int
    }
    match sql {
        Some(s) => push_sqlite_varint(&mut serials, (s.len() as u64) * 2 + 13),
        None => push_sqlite_varint(&mut serials, 0), // NULL
    }

    // Header size includes its own varint length.
    let mut hdr_len = serials.len() + 1;
    if hdr_len > 0x7F {
        hdr_len = serials.len() + 2;
    }
    let mut record = Vec::with_capacity(
        hdr_len + entry_type.len() + name.len() + tbl_name.len() + sql.map_or(0, str::len) + 1,
    );
    push_sqlite_varint(&mut record, hdr_len as u64);
    record.extend_from_slice(&serials);
    record.extend_from_slice(entry_type.as_bytes());
    record.extend_from_slice(name.as_bytes());
    record.extend_from_slice(tbl_name.as_bytes());
    if rootpage != 0 {
        record.push(rootpage);
    }
    if let Some(s) = sql {
        record.extend_from_slice(s.as_bytes());
    }
    record
}

fn write_sqlite_db_header(page1: &mut [u8], page_size: usize, page_count: u32, wal_mode: bool) {
    page1[0..16].copy_from_slice(&SQLITE_MAGIC);
    let raw_ps: u16 = if page_size == 65_536 {
        1
    } else {
        page_size as u16
    };
    page1[16..18].copy_from_slice(&raw_ps.to_be_bytes());
    let ver = if wal_mode { 2u8 } else { 1u8 };
    page1[18] = ver;
    page1[19] = ver;
    page1[20] = 0; // reserved space
    page1[21] = 64; // max embedded payload fraction
    page1[22] = 32; // min embedded payload fraction
    page1[23] = 32; // leaf payload fraction
    page1[28..32].copy_from_slice(&page_count.to_be_bytes());
    page1[40..44].copy_from_slice(&1u32.to_be_bytes()); // schema cookie
    page1[44..48].copy_from_slice(&4u32.to_be_bytes()); // schema format 4
    page1[56..60].copy_from_slice(&1u32.to_be_bytes()); // UTF-8 encoding
    page1[92..96].copy_from_slice(&1u32.to_be_bytes()); // version-valid-for
    page1[96..100].copy_from_slice(&3_045_000u32.to_be_bytes()); // sqlite version
}

fn write_sqlite_interior_page_generic(
    page: &mut [u8],
    header_offset: usize,
    children: &[(u32, u64)],
    right_child: u32,
) {
    let page_size = page.len();
    page[header_offset..].fill(0);
    page[header_offset] = 0x05;
    let cell_count = children.len() as u16;
    page[header_offset + 3..header_offset + 5].copy_from_slice(&cell_count.to_be_bytes());
    page[header_offset + 8..header_offset + 12].copy_from_slice(&right_child.to_be_bytes());

    let mut content_cursor = page_size;
    let ptr_base = header_offset + 12;
    for (i, &(left_child, key)) in children.iter().enumerate() {
        let mut cell = Vec::with_capacity(8);
        cell.extend_from_slice(&left_child.to_be_bytes());
        push_sqlite_varint(&mut cell, key);
        content_cursor -= cell.len();
        page[content_cursor..content_cursor + cell.len()].copy_from_slice(&cell);
        page[ptr_base + i * 2..ptr_base + i * 2 + 2]
            .copy_from_slice(&(content_cursor as u16).to_be_bytes());
    }
    assert!(ptr_base + children.len() * 2 <= content_cursor);
    page[header_offset + 5..header_offset + 7]
        .copy_from_slice(&(content_cursor as u16).to_be_bytes());
}

fn write_sqlite_leaf_table_page(page: &mut [u8], header_offset: usize, rows: &[(u64, &[u8])]) {
    let page_size = page.len();
    page[header_offset..].fill(0);
    page[header_offset] = 0x0D;
    let cell_count = rows.len() as u16;
    page[header_offset + 3..header_offset + 5].copy_from_slice(&cell_count.to_be_bytes());

    let mut content_cursor = page_size;
    let ptr_base = header_offset + 8;
    for (i, &(rowid, payload)) in rows.iter().enumerate() {
        let mut cell = Vec::with_capacity(payload.len() + 10);
        push_sqlite_varint(&mut cell, payload.len() as u64);
        push_sqlite_varint(&mut cell, rowid);
        cell.extend_from_slice(payload);
        content_cursor -= cell.len();
        page[content_cursor..content_cursor + cell.len()].copy_from_slice(&cell);
        page[ptr_base + i * 2..ptr_base + i * 2 + 2]
            .copy_from_slice(&(content_cursor as u16).to_be_bytes());
    }
    assert!(ptr_base + rows.len() * 2 <= content_cursor);
    let content_start_u16 = if content_cursor == 65_536 {
        0u16
    } else {
        content_cursor as u16
    };
    page[header_offset + 5..header_offset + 7].copy_from_slice(&content_start_u16.to_be_bytes());
}

fn sqlite_wal_checksum_le(data: &[u8], init: (u32, u32)) -> (u32, u32) {
    let (mut s1, mut s2) = init;
    for chunk in data.as_chunks::<8>().0 {
        let w0 = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let w1 = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        s1 = s1.wrapping_add(w0).wrapping_add(s2);
        s2 = s2.wrapping_add(w1).wrapping_add(s1);
    }
    (s1, s2)
}

#[test]
fn regression_i4_c1_slt_all_8_page_sizes_and_wal_mode_inspect_parity() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let page_sizes: [u32; 8] = [512, 1024, 2048, 4096, 8192, 16384, 32768, 65536];

    for page_size in page_sizes {
        for wal_mode in [false, true] {
            for populated in [false, true] {
                let tag = format!(
                    "ps{page_size}_{}_{}",
                    if wal_mode { "wal" } else { "del" },
                    if populated { "pop" } else { "empty" }
                );
                let build_path = tmp.path().join(format!("build_{tag}.slt"));
                {
                    let conn = rusqlite::Connection::open(&build_path).expect("open sqlite db");
                    let mut sql = format!(
                        "PRAGMA page_size = {page_size};
                         PRAGMA user_version = 17;
                         PRAGMA application_id = 123456;
                         PRAGMA journal_mode = {};
                         BEGIN;
                         CREATE TABLE seed_tbl (id INTEGER PRIMARY KEY, label TEXT NOT NULL, rank INT DEFAULT 0);",
                        if wal_mode { "WAL" } else { "DELETE" }
                    );
                    if populated {
                        sql.push_str(
                            "CREATE INDEX idx_seed_label_rank ON seed_tbl(label, rank);
                             INSERT INTO seed_tbl VALUES (1, 'albion', 10), (2, 'bowerstone', 20);
                             CREATE TABLE alpha_tbl (k1 INT, k2 INT, v TEXT, PRIMARY KEY (k2, k1));
                             INSERT INTO alpha_tbl VALUES (1, 2, 'ok');",
                        );
                    } else {
                        sql.push_str("DROP TABLE seed_tbl;");
                    }
                    sql.push_str("COMMIT;");
                    if wal_mode {
                        sql.push_str("PRAGMA wal_checkpoint(TRUNCATE);");
                    }
                    conn.execute_batch(&sql).expect("seed db");
                }

                let bytes = std::fs::read(&build_path).expect("read db bytes");
                if wal_mode {
                    assert_eq!(
                        &bytes[18..20],
                        &[2, 2],
                        "{tag}: expected WAL header bytes [2, 2]"
                    );
                } else {
                    assert_eq!(
                        &bytes[18..20],
                        &[1, 1],
                        "{tag}: expected rollback header bytes [1, 1]"
                    );
                }

                // Write standalone copy with zero -wal/-shm sidecars to verify strict parity.
                let standalone_path = tmp.path().join(format!("standalone_{tag}.slt"));
                std::fs::write(&standalone_path, &bytes).expect("write standalone .slt");

                let from_file = inspect_file(&standalone_path).expect("inspect_file must succeed");
                let from_bytes = inspect_bytes(&bytes, Some("standalone.slt"))
                    .expect("inspect_bytes must succeed");
                let from_open = open_slt_schema(&bytes).expect("open_slt_schema must succeed");

                assert_eq!(
                    from_file, from_bytes,
                    "{tag}: inspect_file and inspect_bytes diverged"
                );
                let AssetInspection::Slt(SltInspection::Sqlite3(schema)) = from_bytes else {
                    panic!("{tag}: expected SltInspection::Sqlite3");
                };
                assert_eq!(from_open, schema, "{tag}: open_slt_schema mismatch");
                assert_eq!(
                    schema.page_size, page_size,
                    "{tag}: wrong page_size reported"
                );
                assert_eq!(
                    u64::from(schema.page_size) * u64::from(schema.page_count),
                    schema.size_bytes,
                    "{tag}: page_size * page_count != size_bytes"
                );
                assert_eq!(schema.user_version, 17);
                assert_eq!(schema.application_id, 123_456);
                if populated {
                    // Verify deterministic Rust sorting of tables, composite PKs, columns, and index columns.
                    assert_eq!(schema.tables.len(), 2);
                    assert_eq!(schema.tables[0].name, "alpha_tbl");
                    assert_eq!(schema.tables[0].primary_keys, vec!["k2", "k1"]);
                    assert_eq!(schema.tables[0].row_count, Some(1));
                    assert_eq!(schema.tables[1].name, "seed_tbl");
                    assert_eq!(schema.tables[1].row_count, Some(2));
                    assert_eq!(schema.tables[1].indexes.len(), 1);
                    assert_eq!(schema.tables[1].indexes[0].columns, vec!["label", "rank"]);
                } else {
                    assert!(schema.tables.is_empty());
                }
            }
        }
    }

    // Verify asymmetric WAL headers [1, 2] and [2, 1] succeed in-memory, while unsupported
    // future format versions [3, 3] and [1, 3] continue to fail cleanly!
    let base_path = tmp.path().join("standalone_ps4096_wal_pop.slt");
    let base_bytes = std::fs::read(&base_path).expect("read base WAL db");
    for (w, r) in [(1u8, 2u8), (2u8, 1u8)] {
        let mut variant = base_bytes.clone();
        variant[18] = w;
        variant[19] = r;
        let schema = open_slt_schema(&variant).expect("asymmetric WAL version [1,2]/[2,1] ok");
        assert_eq!(schema.page_size, 4096);
        assert_eq!(schema.tables.len(), 2);
    }
    for (w, r) in [(3u8, 3u8), (1u8, 3u8)] {
        let mut invalid = base_bytes.clone();
        invalid[18] = w;
        invalid[19] = r;
        let err = inspect_slt_bytes(&invalid)
            .expect_err("future SQLite read format version >= 3 must still fail");
        assert!(
            matches!(err, FormatError::SqliteError(_)),
            "expected SqliteError for format ({w}, {r}), got {err:?}"
        );
    }
}

#[test]
fn regression_i4_i3_b1_sqlite_schema_null_sql_order_by_dag_rejected_instantly() {
    use std::time::{Duration, Instant};

    // Exact I3-B1 S3 reproducer: 6-page 64 KiB page-size (384 KiB) SQLite 3 DB whose
    // sqlite_schema DAG expands to 160 * 160 = 25,600 rows with 31 KiB index-matching names
    // and `sql = NULL`. Must be rejected in < 50 ms with zero temp disk spill!
    const PS: usize = 65_536;
    let mut db = vec![0u8; 6 * PS];
    write_sqlite_db_header(&mut db[0..PS], PS, 6, false);

    // Page 1 (0x05): Cell 0 -> Page 2; Cells 1..=159 + right_child -> Page 3.
    let mut p1_children = Vec::with_capacity(160);
    p1_children.push((2u32, 2u64));
    for i in 0..159u64 {
        p1_children.push((3u32, 3 + i));
    }
    write_sqlite_interior_page_generic(&mut db[0..PS], 100, &p1_children, 3);

    // Page 2 (0x0D): valid table `t` + valid index with 31,000-byte name.
    let big_name = "A".repeat(31_000);
    let idx_sql = format!("CREATE INDEX \"{big_name}\" ON t(a)");
    let r1 = encode_sqlite_schema_record("table", "t", "t", 5, Some("CREATE TABLE t(a INT)"));
    let r2 = encode_sqlite_schema_record("index", &big_name, "t", 6, Some(&idx_sql));
    write_sqlite_leaf_table_page(&mut db[PS..2 * PS], 0, &[(1, &r1), (2, &r2)]);

    // Page 3 (0x05): 159 cells + right_child -> Page 4.
    let p3_children: Vec<(u32, u64)> = (0..159u64).map(|i| (4u32, 10 + i)).collect();
    write_sqlite_interior_page_generic(&mut db[2 * PS..3 * PS], 0, &p3_children, 4);

    // Page 4 (0x0D): 1 row with type='table', matching index name, and sql=NULL.
    let r_null = encode_sqlite_schema_record("table", &big_name, "t", 6, None);
    write_sqlite_leaf_table_page(&mut db[3 * PS..4 * PS], 0, &[(100, &r_null)]);

    // Pages 5 & 6: empty table leaf (0x0D) and empty index leaf (0x0A).
    db[4 * PS] = 0x0D;
    db[5 * PS] = 0x0A;

    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("i3_b1_s3.slt");
    std::fs::write(&db_path, &db).expect("write S3 db");

    for (label, res, elapsed) in [
        ("inspect_slt_bytes", {
            let t = Instant::now();
            let r = inspect_slt_bytes(&db).map(|_| ());
            (r, t.elapsed())
        }),
        ("inspect_slt_file", {
            let t = Instant::now();
            let r = inspect_slt_file(&db_path).map(|_| ());
            (r, t.elapsed())
        }),
        ("inspect_bytes(None)", {
            let t = Instant::now();
            let r = inspect_bytes(&db, None).map(|_| ());
            (r, t.elapsed())
        }),
        ("inspect_file", {
            let t = Instant::now();
            let r = inspect_file(&db_path).map(|_| ());
            (r, t.elapsed())
        }),
    ]
    .into_iter()
    .map(|(l, (r, e))| (l, r, e))
    {
        let err = res.expect_err(&format!("{label} must reject I3-B1 sqlite_schema DAG"));
        assert!(
            elapsed < Duration::from_millis(50),
            "{label} took too long on I3-B1 S3 DAG: {elapsed:?}"
        );
        assert!(
            matches!(
                err,
                FormatError::BoundsOverflow {
                    context: "slt.query_budget",
                    ..
                }
            ),
            "{label}: expected slt.query_budget BoundsOverflow, got {err:?}"
        );
    }
}

#[test]
fn regression_i4_i3_b2_orphan_index_dag_overflow_cycle_and_valid_multipage_schema() {
    use std::time::{Duration, Instant};

    let tmp = tempfile::tempdir().expect("tempdir");

    // 1. Vector A: 192 KiB (3 x 64 KiB) orphan-index 65 KiB name Page-1 DAG (60,025 rows).
    const PS: usize = 65_536;
    let mut orphan = vec![0u8; 3 * PS];
    write_sqlite_db_header(&mut orphan[0..PS], PS, 3, false);
    let p1_children: Vec<(u32, u64)> = (0..244u64).map(|i| (2u32, i + 1)).collect();
    write_sqlite_interior_page_generic(&mut orphan[0..PS], 100, &p1_children, 2);
    let p2_children: Vec<(u32, u64)> = (0..244u64).map(|i| (3u32, i + 1)).collect();
    write_sqlite_interior_page_generic(&mut orphan[PS..2 * PS], 0, &p2_children, 3);
    let huge_name = "A".repeat(65_000);
    let orphan_rec = encode_sqlite_schema_record("table", &huge_name, "x", 0, None);
    write_sqlite_leaf_table_page(&mut orphan[2 * PS..3 * PS], 0, &[(1, &orphan_rec)]);

    let orphan_path = tmp.path().join("orphan_192k.slt");
    std::fs::write(&orphan_path, &orphan).expect("write orphan DAG");

    for (label, res, elapsed) in [
        ("inspect_slt_bytes", {
            let t = Instant::now();
            (inspect_slt_bytes(&orphan).map(|_| ()), t.elapsed())
        }),
        ("inspect_slt_file", {
            let t = Instant::now();
            (inspect_slt_file(&orphan_path).map(|_| ()), t.elapsed())
        }),
        ("inspect_bytes(None)", {
            let t = Instant::now();
            (inspect_bytes(&orphan, None).map(|_| ()), t.elapsed())
        }),
        ("inspect_file", {
            let t = Instant::now();
            (inspect_file(&orphan_path).map(|_| ()), t.elapsed())
        }),
    ]
    .into_iter()
    .map(|(l, (r, e))| (l, r, e))
    {
        let err = res.expect_err(&format!("{label} must reject Vector A orphan-index DAG"));
        assert!(
            elapsed < Duration::from_millis(50),
            "{label} took too long on Vector A DAG: {elapsed:?}"
        );
        assert!(
            matches!(
                err,
                FormatError::BoundsOverflow {
                    context: "slt.query_budget",
                    ..
                }
            ),
            "{label}: expected slt.query_budget BoundsOverflow, got {err:?}"
        );
    }

    // 1b. Vector A-WAL: clean 1-page 64 KiB WAL main DB + live checksummed -wal containing the
    // exact same 3-page orphan-index Page-1 DAG! Must still reject in < 50 ms!
    let wal_dag_path = tmp.path().join("wal_embedded_dag.slt");
    let mut main_clean = vec![0u8; PS];
    write_sqlite_db_header(&mut main_clean, PS, 1, true);
    main_clean[100] = 0x0D; // clean empty leaf in main file
    std::fs::write(&wal_dag_path, &main_clean).expect("write clean main WAL db");

    let mut wal_frames_page1 = orphan[0..PS].to_vec();
    wal_frames_page1[18] = 2;
    wal_frames_page1[19] = 2;
    let salt1: u32 = 0x1122_3344;
    let salt2: u32 = 0x5566_7788;
    let mut wal_buf = Vec::with_capacity(32 + 3 * (24 + PS));
    wal_buf.extend_from_slice(&[0x37, 0x7F, 0x06, 0x82]); // LE checksum WAL magic
    wal_buf.extend_from_slice(&3_007_000u32.to_be_bytes());
    wal_buf.extend_from_slice(&(PS as u32).to_be_bytes());
    wal_buf.extend_from_slice(&0u32.to_be_bytes()); // checkpoint seq
    wal_buf.extend_from_slice(&salt1.to_be_bytes());
    wal_buf.extend_from_slice(&salt2.to_be_bytes());
    let mut ck = sqlite_wal_checksum_le(&wal_buf[..24], (0, 0));
    wal_buf.extend_from_slice(&ck.0.to_be_bytes());
    wal_buf.extend_from_slice(&ck.1.to_be_bytes());

    let wal_pages: [(u32, u32, &[u8]); 3] = [
        (1, 0, &wal_frames_page1),
        (2, 0, &orphan[PS..2 * PS]),
        (3, 3, &orphan[2 * PS..3 * PS]),
    ];
    for (pg_no, db_size_after, page_bytes) in wal_pages {
        let mut fhdr = [0u8; 24];
        fhdr[0..4].copy_from_slice(&pg_no.to_be_bytes());
        fhdr[4..8].copy_from_slice(&db_size_after.to_be_bytes());
        fhdr[8..12].copy_from_slice(&salt1.to_be_bytes());
        fhdr[12..16].copy_from_slice(&salt2.to_be_bytes());
        ck = sqlite_wal_checksum_le(&fhdr[..8], ck);
        ck = sqlite_wal_checksum_le(page_bytes, ck);
        fhdr[16..20].copy_from_slice(&ck.0.to_be_bytes());
        fhdr[20..24].copy_from_slice(&ck.1.to_be_bytes());
        wal_buf.extend_from_slice(&fhdr);
        wal_buf.extend_from_slice(page_bytes);
    }
    let mut wal_dag_wal_path = wal_dag_path.as_os_str().to_os_string();
    wal_dag_wal_path.push("-wal");
    std::fs::write(&wal_dag_wal_path, &wal_buf).expect("write WAL DAG sidecar");

    let t_wal_dag = Instant::now();
    let err_wal_dag = inspect_slt_file(&wal_dag_path)
        .expect_err("live WAL-embedded Page-1 DAG must reject immediately");
    assert!(
        t_wal_dag.elapsed() < Duration::from_millis(50),
        "WAL-embedded Page-1 DAG took too long: {:?}",
        t_wal_dag.elapsed()
    );
    assert!(
        matches!(
            err_wal_dag,
            FormatError::BoundsOverflow {
                context: "slt.query_budget",
                ..
            }
        ),
        "expected slt.query_budget BoundsOverflow for WAL DAG, got {err_wal_dag:?}"
    );

    // 2. Vector B: 16 KiB (4 x 4 KiB) overflow cycle (Page 3 <-> Page 4) declaring 15 MiB `name`.
    const PS4K: usize = 4_096;
    let mut ovf = vec![0u8; 4 * PS4K];
    write_sqlite_db_header(&mut ovf[0..PS4K], PS4K, 4, false);
    // Page 1 (0x0D leaf) with 1 cell declaring 15,000,000-byte name spilling to Page 3.
    let declared_name_len = 15_000_000u64;
    let mut serials = Vec::new();
    push_sqlite_varint(&mut serials, 5 * 2 + 13); // "table"
    push_sqlite_varint(&mut serials, declared_name_len * 2 + 13); // 15 MiB name
    push_sqlite_varint(&mut serials, 15); // "x" (len=1 -> 2*1 + 13 = 15)
    push_sqlite_varint(&mut serials, 8); // rootpage 0
    push_sqlite_varint(&mut serials, 0); // sql NULL
    let rec_hdr_len = serials.len() + 1;
    let total_payload_len = (rec_hdr_len as u64) + 5 + declared_name_len + 1;
    // SQLite local payload threshold on 4096-byte leaf table page:
    // U = 4096, X = U - 35 = 4061, M = ((U - 12) * 32 / 255) - 23 = 489.
    // K = M + ((P - M) % (U - 4)); if K <= X { K } else { M }.
    let u = PS4K as u64;
    let x = u - 35;
    let m = ((u - 12) * 32 / 255) - 23;
    let k = m + ((total_payload_len - m) % (u - 4));
    let local_len = if k <= x { k } else { m } as usize;

    let mut local_payload = vec![b'A'; local_len];
    let mut prefix = Vec::new();
    push_sqlite_varint(&mut prefix, rec_hdr_len as u64);
    prefix.extend_from_slice(&serials);
    prefix.extend_from_slice(b"table");
    local_payload[..prefix.len()].copy_from_slice(&prefix);

    let mut ovf_cell = Vec::with_capacity(local_len + 16);
    push_sqlite_varint(&mut ovf_cell, total_payload_len);
    push_sqlite_varint(&mut ovf_cell, 1); // rowid
    ovf_cell.extend_from_slice(&local_payload);
    ovf_cell.extend_from_slice(&3u32.to_be_bytes()); // first overflow page = 3

    let cell_start = PS4K - ovf_cell.len();
    ovf[100] = 0x0D;
    ovf[103..105].copy_from_slice(&1u16.to_be_bytes());
    ovf[105..107].copy_from_slice(&(cell_start as u16).to_be_bytes());
    ovf[108..110].copy_from_slice(&(cell_start as u16).to_be_bytes());
    ovf[cell_start..PS4K].copy_from_slice(&ovf_cell);

    // Page 3 -> Page 4 -> Page 3 overflow cycle.
    ovf[2 * PS4K..2 * PS4K + 4].copy_from_slice(&4u32.to_be_bytes());
    ovf[3 * PS4K..3 * PS4K + 4].copy_from_slice(&3u32.to_be_bytes());

    let ovf_path = tmp.path().join("overflow_cycle_16k.slt");
    std::fs::write(&ovf_path, &ovf).expect("write overflow cycle db");

    let t_ovf = Instant::now();
    let err_ovf_bytes = inspect_slt_bytes(&ovf)
        .expect_err("16 KiB 15 MiB overflow cycle must reject before SQLite opens");
    let err_ovf_file =
        inspect_slt_file(&ovf_path).expect_err("16 KiB overflow cycle file must reject cleanly");
    assert!(
        t_ovf.elapsed() < Duration::from_millis(50),
        "overflow cycle took too long: {:?}",
        t_ovf.elapsed()
    );
    // Iteration 5 NEW-6 catches `0x0D` overflow cycles in pure Rust before opening SQLite.
    for (label, err) in [("bytes", err_ovf_bytes), ("file", err_ovf_file)] {
        match err {
            FormatError::BoundsOverflow {
                context: "slt.query_budget",
                detail,
            } => assert!(
                detail.contains("overflow page cycle/reuse detected"),
                "{label}: expected overflow cycle rejection, got: {detail}"
            ),
            other => panic!("{label}: expected slt.query_budget BoundsOverflow, got {other:?}"),
        }
    }

    // 2b. Non-cyclic 15 MiB overflow chain (Page 3 -> Page 4 -> 0) still exercises SQLITE_LIMIT_LENGTH!
    let mut ovf_non_cyclic = ovf.clone();
    ovf_non_cyclic[3 * PS4K..3 * PS4K + 4].copy_from_slice(&0u32.to_be_bytes());
    let ovf_nc_path = tmp.path().join("overflow_non_cyclic_16k.slt");
    std::fs::write(&ovf_nc_path, &ovf_non_cyclic).expect("write non-cyclic overflow db");
    let t_ovf_nc = Instant::now();
    let err_nc_bytes = inspect_slt_bytes(&ovf_non_cyclic)
        .expect_err("16 KiB non-cyclic 15 MiB payload must reject under SQLITE_LIMIT_LENGTH");
    let err_nc_file = inspect_slt_file(&ovf_nc_path)
        .expect_err("16 KiB non-cyclic 15 MiB payload file must reject cleanly");
    assert!(
        t_ovf_nc.elapsed() < Duration::from_millis(100),
        "non-cyclic overflow check took too long: {:?}",
        t_ovf_nc.elapsed()
    );
    assert!(matches!(err_nc_bytes, FormatError::SqliteError(_)));
    assert!(matches!(err_nc_file, FormatError::SqliteError(_)));

    // 3. Valid multi-page `sqlite_schema` DB (120 tables across page_size=512 and 4096,
    // both rollback and WAL, plus a live uncheckpointed WAL DB) -> ZERO false positives!
    for page_size in [512u32, 4096u32] {
        for wal_mode in [false, true] {
            let valid_mp_path = tmp.path().join(format!(
                "valid_multipage_{page_size}_{}.slt",
                if wal_mode { "wal" } else { "del" }
            ));
            {
                let conn = rusqlite::Connection::open(&valid_mp_path).expect("open multipage db");
                let mut ddl = format!(
                    "PRAGMA page_size = {page_size};
                     PRAGMA journal_mode = {};
                     BEGIN;",
                    if wal_mode { "WAL" } else { "DELETE" }
                );
                for i in 0..120usize {
                    ddl.push_str(&format!(
                        "CREATE TABLE tbl_{i:03} (id INTEGER PRIMARY KEY, col_a TEXT NOT NULL, col_b REAL DEFAULT 1.5);
                         CREATE INDEX idx_tbl_{i:03}_a ON tbl_{i:03}(col_a);"
                    ));
                }
                ddl.push_str("COMMIT;");
                if wal_mode {
                    ddl.push_str("PRAGMA wal_checkpoint(TRUNCATE);");
                }
                conn.execute_batch(&ddl).expect("create 120 tables");
            }

            let mp_bytes = std::fs::read(&valid_mp_path).expect("read multipage db");
            // Prove Page 1 is genuinely an interior table B-tree page (0x05) exercising our validator!
            assert_eq!(
                mp_bytes[100], 0x05,
                "120-table DB (ps={page_size}) must have interior 0x05 Page 1 sqlite_schema"
            );

            let mp_standalone = tmp.path().join(format!(
                "valid_multipage_standalone_{page_size}_{}.slt",
                if wal_mode { "wal" } else { "del" }
            ));
            std::fs::write(&mp_standalone, &mp_bytes).expect("write standalone multipage db");

            let from_file = inspect_file(&mp_standalone).expect("inspect multipage file");
            let from_bytes =
                inspect_bytes(&mp_bytes, Some("multipage.slt")).expect("inspect multipage bytes");
            assert_eq!(from_file, from_bytes);
            let AssetInspection::Slt(SltInspection::Sqlite3(schema)) = from_bytes else {
                panic!("expected Sqlite3");
            };
            assert_eq!(schema.page_size, page_size);
            assert_eq!(schema.tables.len(), 120);
            assert_eq!(schema.tables[0].name, "tbl_000");
            assert_eq!(schema.tables[119].name, "tbl_119");
        }
    }

    // 3b. Valid live UNCHECKPOINTED WAL DB with 120 tables sitting in `-wal` (never checkpointed!).
    let live_wal_path = tmp.path().join("live_uncheckpointed_wal.slt");
    let live_conn = rusqlite::Connection::open(&live_wal_path).expect("open live wal db");
    let mut live_ddl = String::from(
        "PRAGMA page_size = 4096;
         PRAGMA journal_mode = WAL;
         PRAGMA wal_autocheckpoint = 0;
         BEGIN;",
    );
    for i in 0..120usize {
        live_ddl.push_str(&format!(
            "CREATE TABLE live_{i:03} (id INTEGER PRIMARY KEY, val TEXT);"
        ));
    }
    live_ddl.push_str("COMMIT;");
    live_conn
        .execute_batch(&live_ddl)
        .expect("create 120 uncheckpointed WAL tables");
    let mut live_wal_sidecar = live_wal_path.as_os_str().to_os_string();
    live_wal_sidecar.push("-wal");
    assert!(
        std::fs::metadata(&live_wal_sidecar)
            .expect("live -wal must exist")
            .len()
            > 4096,
        "expected non-empty uncheckpointed -wal sidecar"
    );
    let SltInspection::Sqlite3(live_schema) =
        inspect_slt_file(&live_wal_path).expect("live uncheckpointed WAL DB must inspect cleanly")
    else {
        panic!("expected Sqlite3");
    };
    assert_eq!(live_schema.tables.len(), 120);
    assert_eq!(live_schema.tables[0].name, "live_000");
    assert_eq!(live_schema.tables[119].name, "live_119");
    drop(live_conn);
}

#[test]
fn regression_i4_i3_b3_zip_large_non_utf8_names_16_eocd_identical_and_shifted_cd() {
    use std::time::{Duration, Instant};

    let build_big_cd_entry = || -> Vec<u8> {
        let name_len = u16::MAX; // 65,535 bytes of 0xFF (CP437 / lossy UTF-8 path)
        let mut entry = Vec::with_capacity(46 + usize::from(name_len));
        entry.extend_from_slice(&ZIP_CD_HEADER_SIG);
        entry.extend_from_slice(&45u16.to_le_bytes()); // ver_made
        entry.extend_from_slice(&20u16.to_le_bytes()); // ver_need
        entry.extend_from_slice(&0u16.to_le_bytes()); // gp_flags = 0 (non-UTF-8 lossy path)
        entry.extend_from_slice(&0u16.to_le_bytes()); // Store
        entry.extend_from_slice(&0u16.to_le_bytes()); // mod_time
        entry.extend_from_slice(&0u16.to_le_bytes()); // mod_date
        entry.extend_from_slice(&0u32.to_le_bytes()); // crc32
        entry.extend_from_slice(&0u32.to_le_bytes()); // comp
        entry.extend_from_slice(&0u32.to_le_bytes()); // uncomp
        entry.extend_from_slice(&name_len.to_le_bytes());
        entry.extend_from_slice(&0u16.to_le_bytes()); // extra_len
        entry.extend_from_slice(&0u16.to_le_bytes()); // comment_len
        entry.extend_from_slice(&0u16.to_le_bytes()); // disk_start
        entry.extend_from_slice(&0u16.to_le_bytes()); // int_attrs
        entry.extend_from_slice(&0u32.to_le_bytes()); // ext_attrs
        entry.extend_from_slice(&0u32.to_le_bytes()); // local_header_offset
        entry.resize(46 + usize::from(name_len), 0xFF);
        entry
    };

    let big_entry = build_big_cd_entry();
    let stride = big_entry.len(); // 65,581 bytes
    let mut bad_entry = [0u8; 46];
    bad_entry[0..4].copy_from_slice(b"BAD!");

    // 1. Identical-CD 1.00 MiB bomb: 16 entries x 65,535 B 0xFF + BAD! + 16 EOCDs pointing at
    // identical (cd_offset=0, cd_size, total_entries=17). Descriptor dedup rejects in 1x pass!
    let k_ident = 16usize;
    let cd_size_ident = (k_ident * stride + 46) as u32;
    let mut ident_buf = Vec::with_capacity((cd_size_ident as usize) + 16 * 22);
    for _ in 0..k_ident {
        ident_buf.extend_from_slice(&big_entry);
    }
    ident_buf.extend_from_slice(&bad_entry);
    for eocd_idx in 0..16usize {
        let comment_len = ((15 - eocd_idx) * 22) as u16;
        ident_buf.extend_from_slice(&ZIP_EOCD_SIG);
        ident_buf.extend_from_slice(&0u16.to_le_bytes());
        ident_buf.extend_from_slice(&0u16.to_le_bytes());
        ident_buf.extend_from_slice(&((k_ident + 1) as u16).to_le_bytes());
        ident_buf.extend_from_slice(&((k_ident + 1) as u16).to_le_bytes());
        ident_buf.extend_from_slice(&cd_size_ident.to_le_bytes());
        ident_buf.extend_from_slice(&0u32.to_le_bytes()); // identical cd_offset = 0
        ident_buf.extend_from_slice(&comment_len.to_le_bytes());
    }

    let t0 = Instant::now();
    let err_ident = parse_zip_archive(&ident_buf)
        .expect_err("identical-CD 16-EOCD 65 KiB 0xFF bomb must reject in 1x pass");
    assert!(
        t0.elapsed() < Duration::from_millis(250),
        "identical-CD bomb took too long: {:?}",
        t0.elapsed()
    );
    assert!(
        matches!(
            err_ident,
            FormatError::CorruptArchive {
                context: "zip.cd.entry.sig",
                ..
            }
        ),
        "expected CorruptArchive(zip.cd.entry.sig) on 1x dedup rejection, got {err_ident:?}"
    );

    // 2. Shifted-CD 4.00 MiB bomb: 64 entries x 65,535 B 0xFF + BAD! + 16 EOCDs with distinct
    // shifted (cd_offset = k*stride, cd_size, total_entries = 65 - k) so dedup cannot fire;
    // cumulative `zip.scanned_cd_bytes` MUST fire at <= 2x input bytes!
    let k_shift = 64usize;
    let total_cd_bytes = k_shift * stride + 46;
    let mut shift_buf = Vec::with_capacity(total_cd_bytes + 16 * 22);
    for _ in 0..k_shift {
        shift_buf.extend_from_slice(&big_entry);
    }
    shift_buf.extend_from_slice(&bad_entry);
    for k in 0..16usize {
        let entries_k = (k_shift + 1 - k) as u16;
        let cd_offset_k = (k * stride) as u32;
        let cd_size_k = (total_cd_bytes - k * stride) as u32;
        let comment_len_k = ((15 - k) * 22) as u16;
        shift_buf.extend_from_slice(&ZIP_EOCD_SIG);
        shift_buf.extend_from_slice(&0u16.to_le_bytes());
        shift_buf.extend_from_slice(&0u16.to_le_bytes());
        shift_buf.extend_from_slice(&entries_k.to_le_bytes());
        shift_buf.extend_from_slice(&entries_k.to_le_bytes());
        shift_buf.extend_from_slice(&cd_size_k.to_le_bytes());
        shift_buf.extend_from_slice(&cd_offset_k.to_le_bytes());
        shift_buf.extend_from_slice(&comment_len_k.to_le_bytes());
    }

    let t1 = Instant::now();
    let err_shift = parse_zip_archive(&shift_buf)
        .expect_err("shifted-CD 16-EOCD 65 KiB 0xFF bomb must trip zip.scanned_cd_bytes");
    assert!(
        t1.elapsed() < Duration::from_millis(500),
        "shifted-CD bomb took too long: {:?}",
        t1.elapsed()
    );
    assert!(
        matches!(
            err_shift,
            FormatError::BoundsOverflow {
                context: "zip.scanned_cd_bytes",
                ..
            }
        ),
        "expected zip.scanned_cd_bytes BoundsOverflow, got {err_shift:?}"
    );

    // 3. Valid single-EOCD ZIP containing a 65,535-byte CP437/lossy entry must still succeed!
    let mut valid_big = Vec::with_capacity(stride + 22);
    valid_big.extend_from_slice(&big_entry);
    valid_big.extend_from_slice(&ZIP_EOCD_SIG);
    valid_big.extend_from_slice(&0u16.to_le_bytes());
    valid_big.extend_from_slice(&0u16.to_le_bytes());
    valid_big.extend_from_slice(&1u16.to_le_bytes());
    valid_big.extend_from_slice(&1u16.to_le_bytes());
    valid_big.extend_from_slice(&(stride as u32).to_le_bytes());
    valid_big.extend_from_slice(&0u32.to_le_bytes());
    valid_big.extend_from_slice(&0u16.to_le_bytes());
    let parsed_valid =
        parse_zip_archive(&valid_big).expect("valid single 65 KiB entry ZIP must parse");
    assert_eq!(parsed_valid.total_entries, 1);
    assert_eq!(parsed_valid.entries[0].name.chars().count(), 65_535);
}

// ============================================================================
// 12. Iteration 5 Regression Tests (Exact sqlite3.c Parity, Dual-Fuse & ZIP Alloc)
// ============================================================================

fn build_synthetic_wal_le(
    page_size: usize,
    salt1: u32,
    salt2: u32,
    frames: &[(u32, u32, &[u8])],
) -> Vec<u8> {
    let mut wal = Vec::with_capacity(32 + frames.len() * (24 + page_size));
    wal.extend_from_slice(&[0x37, 0x7F, 0x06, 0x82]); // LE checksum WAL magic
    wal.extend_from_slice(&3_007_000u32.to_be_bytes());
    wal.extend_from_slice(&(page_size as u32).to_be_bytes());
    wal.extend_from_slice(&0u32.to_be_bytes()); // checkpoint sequence
    wal.extend_from_slice(&salt1.to_be_bytes());
    wal.extend_from_slice(&salt2.to_be_bytes());
    let mut ck = sqlite_wal_checksum_le(&wal[..24], (0, 0));
    wal.extend_from_slice(&ck.0.to_be_bytes());
    wal.extend_from_slice(&ck.1.to_be_bytes());

    for &(pg_no, db_size_after, page_bytes) in frames {
        assert_eq!(page_bytes.len(), page_size);
        let mut fhdr = [0u8; 24];
        fhdr[0..4].copy_from_slice(&pg_no.to_be_bytes());
        fhdr[4..8].copy_from_slice(&db_size_after.to_be_bytes());
        fhdr[8..12].copy_from_slice(&salt1.to_be_bytes());
        fhdr[12..16].copy_from_slice(&salt2.to_be_bytes());
        ck = sqlite_wal_checksum_le(&fhdr[..8], ck);
        ck = sqlite_wal_checksum_le(page_bytes, ck);
        fhdr[16..20].copy_from_slice(&ck.0.to_be_bytes());
        fhdr[20..24].copy_from_slice(&ck.1.to_be_bytes());
        wal.extend_from_slice(&fhdr);
        wal.extend_from_slice(page_bytes);
    }
    wal
}

fn write_sqlite_interior_page_at_offset(
    page: &mut [u8],
    header_offset: usize,
    cell_area_start: usize,
    children: &[(u32, u64)],
    right_child: u32,
) {
    page[header_offset..].fill(0);
    page[header_offset] = 0x05;
    let cell_count = children.len() as u16;
    page[header_offset + 3..header_offset + 5].copy_from_slice(&cell_count.to_be_bytes());
    page[header_offset + 5..header_offset + 7]
        .copy_from_slice(&(cell_area_start as u16).to_be_bytes());
    page[header_offset + 8..header_offset + 12].copy_from_slice(&right_child.to_be_bytes());

    let ptr_base = header_offset + 12;
    let mut cursor = cell_area_start;
    for (i, &(left_child, key)) in children.iter().enumerate() {
        let mut cell = Vec::with_capacity(8);
        cell.extend_from_slice(&left_child.to_be_bytes());
        push_sqlite_varint(&mut cell, key);
        assert!(ptr_base + (i + 1) * 2 <= cell_area_start);
        assert!(cursor + cell.len() < page.len());
        page[cursor..cursor + cell.len()].copy_from_slice(&cell);
        page[ptr_base + i * 2..ptr_base + i * 2 + 2]
            .copy_from_slice(&(cursor as u16).to_be_bytes());
        cursor += cell.len();
    }
}

fn assert_slt_query_budget_fast<T: std::fmt::Debug>(
    label: &str,
    res: Result<T, FormatError>,
    elapsed: std::time::Duration,
    expected_detail_substr: &str,
) {
    let err = res.expect_err(&format!("{label} must reject adversarial sqlite_schema"));
    assert!(
        elapsed < std::time::Duration::from_millis(50),
        "{label} took too long ({elapsed:?}); pre-validator was bypassed!"
    );
    match err {
        FormatError::BoundsOverflow {
            context: "slt.query_budget",
            detail,
        } => {
            assert!(
                detail.contains(expected_detail_substr),
                "{label}: expected detail containing '{expected_detail_substr}', got: {detail}"
            );
        }
        other => panic!("{label}: expected BoundsOverflow(slt.query_budget), got {other:?}"),
    }
}

fn assert_all_4_entrypoints_reject_fast(
    prefix: &str,
    db: &[u8],
    path: &std::path::Path,
    expected_detail_substr: &str,
) {
    use std::time::Instant;

    let t = Instant::now();
    let r = inspect_slt_bytes(db).map(|_| ());
    assert_slt_query_budget_fast(
        &format!("{prefix}/inspect_slt_bytes"),
        r,
        t.elapsed(),
        expected_detail_substr,
    );

    let t = Instant::now();
    let r = inspect_slt_file(path).map(|_| ());
    assert_slt_query_budget_fast(
        &format!("{prefix}/inspect_slt_file"),
        r,
        t.elapsed(),
        expected_detail_substr,
    );

    let t = Instant::now();
    let r = inspect_bytes(db, None).map(|_| ());
    assert_slt_query_budget_fast(
        &format!("{prefix}/inspect_bytes"),
        r,
        t.elapsed(),
        expected_detail_substr,
    );

    let t = Instant::now();
    let r = inspect_file(path).map(|_| ());
    assert_slt_query_budget_fast(
        &format!("{prefix}/inspect_file"),
        r,
        t.elapsed(),
        expected_detail_substr,
    );
}

#[test]
fn regression_i5_r2_i4_b1_poison_right_child_lifo_bypass_all_4_entrypoints() {
    const PS: usize = 65_536;
    let tmp = tempfile::tempdir().expect("tempdir");

    let build_base_5page = |left_dag_on_left: bool| -> Vec<u8> {
        let mut db = vec![0u8; 5 * PS];
        write_sqlite_db_header(&mut db[0..PS], PS, 5, false);
        if left_dag_on_left {
            // Page 1 (0x05): left_child = 2 (DAG), right_child = 5 (poisoned).
            write_sqlite_interior_page_generic(&mut db[0..PS], 100, &[(2u32, 1u64)], 5);
        } else {
            // Mirror variant: left_child = 5 (poisoned), right_child = 2 (DAG).
            write_sqlite_interior_page_generic(&mut db[0..PS], 100, &[(5u32, 1u64)], 2);
        }
        let p2_children: Vec<(u32, u64)> = (1..=149u64).map(|k| (3u32, k)).collect();
        write_sqlite_interior_page_generic(&mut db[PS..2 * PS], 0, &p2_children, 3);
        let p3_children: Vec<(u32, u64)> = (1..=149u64).map(|k| (4u32, k)).collect();
        write_sqlite_interior_page_generic(&mut db[2 * PS..3 * PS], 0, &p3_children, 4);
        let rec = encode_sqlite_schema_record("table", &"B".repeat(65_000), "x", 0, None);
        write_sqlite_leaf_table_page(&mut db[3 * PS..4 * PS], 0, &[(1, &rec)]);
        db
    };

    // Variant A: Page 5 has invalid page type 0x00 (on right_child).
    let db_a = build_base_5page(true);
    let path_a = tmp.path().join("poison_right_0x00.slt");
    std::fs::write(&path_a, &db_a).expect("write variant A");
    assert_all_4_entrypoints_reject_fast(
        "r2_i4_b1_right_0x00",
        &db_a,
        &path_a,
        "sqlite_schema B-tree DAG/cycle detected",
    );

    // Variant B: Page 5 is 0x05 with corrupt cell_count = 65535 (on right_child).
    let mut db_b = build_base_5page(true);
    db_b[4 * PS] = 0x05;
    db_b[4 * PS + 3..4 * PS + 5].copy_from_slice(&u16::MAX.to_be_bytes());
    db_b[4 * PS + 8..4 * PS + 12].copy_from_slice(&4u32.to_be_bytes());
    let path_b = tmp.path().join("poison_right_cc65535.slt");
    std::fs::write(&path_b, &db_b).expect("write variant B");
    assert_all_4_entrypoints_reject_fast(
        "r2_i4_b1_right_cc65535",
        &db_b,
        &path_b,
        "sqlite_schema B-tree DAG/cycle detected",
    );

    // Variant C: Poison 0x00 on left_child = 5, DAG on right_child = 2 (tests `continue` vs early return).
    let db_c = build_base_5page(false);
    let path_c = tmp.path().join("poison_left_0x00.slt");
    std::fs::write(&path_c, &db_c).expect("write variant C");
    assert_all_4_entrypoints_reject_fast(
        "r2_i4_b1_left_0x00",
        &db_c,
        &path_c,
        "sqlite_schema B-tree DAG/cycle detected",
    );
}

#[test]
fn regression_i5_r2_i4_b2_truncated_final_page_floor_division_and_short_read() {
    const PS: usize = 65_536;
    let tmp = tempfile::tempdir().expect("tempdir");

    // Sub-case 2A: 262,143 B (4 * 65536 - 1), Page 2 points 100x to 1-byte-truncated Page 4.
    let mut db_2a = vec![0u8; 4 * PS];
    write_sqlite_db_header(&mut db_2a[0..PS], PS, 4, false);
    write_sqlite_interior_page_generic(&mut db_2a[0..PS], 100, &[(2u32, 1u64)], 3);
    let p2_to_4: Vec<(u32, u64)> = (1..=99u64).map(|k| (4u32, k)).collect();
    write_sqlite_interior_page_generic(&mut db_2a[PS..2 * PS], 0, &p2_to_4, 4);
    let rec_c = encode_sqlite_schema_record("table", &"C".repeat(65_000), "x", 0, None);
    write_sqlite_leaf_table_page(&mut db_2a[2 * PS..3 * PS], 0, &[(1, &rec_c)]);
    let p4_to_3: Vec<(u32, u64)> = (1..=99u64).map(|k| (3u32, k)).collect();
    write_sqlite_interior_page_at_offset(&mut db_2a[3 * PS..4 * PS], 0, 2000, &p4_to_3, 3);
    db_2a.truncate(4 * PS - 1);
    assert_eq!(db_2a.len(), 262_143);

    let path_2a = tmp.path().join("trunc_last_page_2a.slt");
    std::fs::write(&path_2a, &db_2a).expect("write 2a");
    assert_all_4_entrypoints_reject_fast(
        "r2_i4_b2_subcase_2a",
        &db_2a,
        &path_2a,
        "sqlite_schema B-tree DAG/cycle detected",
    );

    // Sub-case 2B: 262,143 B, Page 1 has a SINGLE pointer to truncated interior Page 4,
    // forcing `SqlitePageReader::read_page` to zero-pad byte 65535 on BOTH Bytes & File!
    let mut db_2b = vec![0u8; 4 * PS];
    write_sqlite_db_header(&mut db_2b[0..PS], PS, 4, false);
    write_sqlite_interior_page_generic(&mut db_2b[0..PS], 100, &[(4u32, 1u64)], 2);
    let rec_d = encode_sqlite_schema_record("table", &"D".repeat(65_000), "x", 0, None);
    write_sqlite_leaf_table_page(&mut db_2b[PS..2 * PS], 0, &[(1, &rec_d)]);
    let p3_to_2: Vec<(u32, u64)> = (1..=99u64).map(|k| (2u32, k)).collect();
    write_sqlite_interior_page_generic(&mut db_2b[2 * PS..3 * PS], 0, &p3_to_2, 2);
    write_sqlite_interior_page_at_offset(&mut db_2b[3 * PS..4 * PS], 0, 2000, &p4_to_3, 3);
    db_2b.truncate(4 * PS - 1);
    assert_eq!(db_2b.len(), 262_143);

    let path_2b = tmp.path().join("trunc_last_page_2b.slt");
    std::fs::write(&path_2b, &db_2b).expect("write 2b");
    assert_all_4_entrypoints_reject_fast(
        "r2_i4_b2_subcase_2b",
        &db_2b,
        &path_2b,
        "sqlite_schema B-tree DAG/cycle detected",
    );
}

#[test]
fn regression_i5_r2_i4_b3_and_new1_new2_new3_wal_overlay_parity() {
    use std::time::Instant;

    const PS: usize = 65_536;
    let tmp = tempfile::tempdir().expect("tempdir");

    // Shared 192 KiB WAL-mode malicious main DB (3-page orphan-index DAG).
    let mut mal_wal_db = vec![0u8; 3 * PS];
    write_sqlite_db_header(&mut mal_wal_db[0..PS], PS, 3, true);
    let p1_ch: Vec<(u32, u64)> = (1..=149u64).map(|k| (2u32, k)).collect();
    write_sqlite_interior_page_generic(&mut mal_wal_db[0..PS], 100, &p1_ch, 2);
    let p2_ch: Vec<(u32, u64)> = (1..=149u64).map(|k| (3u32, k)).collect();
    write_sqlite_interior_page_generic(&mut mal_wal_db[PS..2 * PS], 0, &p2_ch, 3);
    let rec_a = encode_sqlite_schema_record("table", &"A".repeat(65_000), "x", 0, None);
    write_sqlite_leaf_table_page(&mut mal_wal_db[2 * PS..3 * PS], 0, &[(1, &rec_a)]);

    // Shared 64 KiB clean WAL-mode main DB.
    let mut clean_wal_db = vec![0u8; PS];
    write_sqlite_db_header(&mut clean_wal_db, PS, 1, true);
    clean_wal_db[100] = 0x0D;

    let zero_page = vec![0u8; PS];

    let check_file_entrypoints = |label: &str, db_path: &std::path::Path| {
        let t = Instant::now();
        let r = inspect_slt_file(db_path).map(|_| ());
        assert_slt_query_budget_fast(
            &format!("{label}/inspect_slt_file"),
            r,
            t.elapsed(),
            "sqlite_schema B-tree DAG/cycle detected",
        );

        let t = Instant::now();
        let r = inspect_file(db_path).map(|_| ());
        assert_slt_query_budget_fast(
            &format!("{label}/inspect_file"),
            r,
            t.elapsed(),
            "sqlite_schema B-tree DAG/cycle detected",
        );
    };

    let write_pair = |name: &str, main_bytes: &[u8], wal_bytes: &[u8]| -> std::path::PathBuf {
        let db_path = tmp.path().join(format!("{name}.slt"));
        std::fs::write(&db_path, main_bytes).expect("write main db");
        let mut wal_path = db_path.as_os_str().to_os_string();
        wal_path.push("-wal");
        std::fs::write(&wal_path, wal_bytes).expect("write -wal");
        db_path
    };

    // 3a-i: Frame 1 has page_no == 0, Frame 2 has clean Page 1, next to malicious main DB.
    let wal_3ai = build_synthetic_wal_le(
        PS,
        0x1122_3344,
        0x5566_7788,
        &[(0, 0, &zero_page), (1, 3, &clean_wal_db)],
    );
    let p_3ai = write_pair("wal_3ai_pgno0_frame1", &mal_wal_db, &wal_3ai);
    check_file_entrypoints("r2_i4_b3_3ai", &p_3ai);

    // 3a-ii: Tx 1 (Frames 1..3) commits DAG, Frame 4 has page_no == 0, Frame 5 commits clean Page 1.
    let wal_3aii = build_synthetic_wal_le(
        PS,
        0x1122_3344,
        0x5566_7788,
        &[
            (1, 0, &mal_wal_db[0..PS]),
            (2, 0, &mal_wal_db[PS..2 * PS]),
            (3, 3, &mal_wal_db[2 * PS..3 * PS]),
            (0, 0, &zero_page),
            (1, 1, &clean_wal_db),
        ],
    );
    let p_3aii = write_pair("wal_3aii_pgno0_mid", &clean_wal_db, &wal_3aii);
    check_file_entrypoints("r2_i4_b3_3aii", &p_3aii);

    // 3b: 16 MiB + 1 B sparse zero-padded -wal (valid 32 B header with zero salt + zero tail)
    // hiding malicious main DB DAG (must stop at Frame 1 in < 1 ms, never skip validation!).
    let wal_3b_hdr = build_synthetic_wal_le(PS, 0, 0, &[]);
    let p_3b = write_pair("wal_3b_sparse_16mib_empty", &mal_wal_db, &wal_3b_hdr);
    {
        let mut wal_path = p_3b.as_os_str().to_os_string();
        wal_path.push("-wal");
        let f = std::fs::OpenOptions::new()
            .write(true)
            .open(&wal_path)
            .expect("open sparse wal 3b");
        f.set_len(16 * 1024 * 1024 + 1)
            .expect("extend sparse wal 3b");
    }
    check_file_entrypoints("r2_i4_b3_3b_sparse_empty", &p_3b);

    // 3c: 16 MiB + 1 B sparse zero-padded -wal with 3-frame committed DAG + zero tail next to clean main DB.
    let wal_3c_prefix = build_synthetic_wal_le(
        PS,
        0x3344_5566,
        0x7788_99AA,
        &[
            (1, 0, &mal_wal_db[0..PS]),
            (2, 0, &mal_wal_db[PS..2 * PS]),
            (3, 3, &mal_wal_db[2 * PS..3 * PS]),
        ],
    );
    let p_3c = write_pair("wal_3c_sparse_16mib_dag", &clean_wal_db, &wal_3c_prefix);
    {
        let mut wal_path = p_3c.as_os_str().to_os_string();
        wal_path.push("-wal");
        let f = std::fs::OpenOptions::new()
            .write(true)
            .open(&wal_path)
            .expect("open sparse wal 3c");
        f.set_len(16 * 1024 * 1024 + 1)
            .expect("extend sparse wal 3c");
    }
    check_file_entrypoints("r2_i4_b3_3c_sparse_dag", &p_3c);

    // 3d: 512 B main DB with header[20] = 255 (usable_size = 257 < 480) + WAL Page 1 header[20] = 0 DAG.
    const PS512: usize = 512;
    let mut main512 = vec![0u8; 4 * PS512];
    write_sqlite_db_header(&mut main512[0..PS512], PS512, 4, true);
    main512[20] = 255; // stale invalid reserved space in main file only
    main512[100] = 0x0D;

    let mut wp1 = vec![0u8; PS512];
    write_sqlite_db_header(&mut wp1, PS512, 4, true);
    wp1[20] = 0; // valid reserved space in resolved WAL Page 1!
    let wp1_ch: Vec<(u32, u64)> = (1..=40u64).map(|k| (2u32, k)).collect();
    write_sqlite_interior_page_generic(&mut wp1, 100, &wp1_ch, 2);

    let mut wp2 = vec![0u8; PS512];
    let wp2_ch: Vec<(u32, u64)> = (1..=40u64).map(|k| (3u32, k)).collect();
    write_sqlite_interior_page_generic(&mut wp2, 0, &wp2_ch, 3);

    let mut wp3 = vec![0u8; PS512];
    let wp3_ch: Vec<(u32, u64)> = (1..=40u64).map(|k| (4u32, k)).collect();
    write_sqlite_interior_page_generic(&mut wp3, 0, &wp3_ch, 4);

    let mut wp4 = vec![0u8; PS512];
    let rec_e = encode_sqlite_schema_record("table", &"E".repeat(400), "x", 0, None);
    write_sqlite_leaf_table_page(&mut wp4, 0, &[(1, &rec_e)]);

    let wal_3d = build_synthetic_wal_le(
        PS512,
        0x4455_6677,
        0x8899_AABB,
        &[(1, 0, &wp1), (2, 0, &wp2), (3, 0, &wp3), (4, 4, &wp4)],
    );
    let p_3d = write_pair("wal_3d_reserved255", &main512, &wal_3d);
    check_file_entrypoints("r2_i4_b3_3d_reserved255", &p_3d);

    // 3e (NEW-1): [1, 1] DELETE-mode clean main DB beside malicious -wal containing Page-1 DAG!
    let mut clean_del_db = vec![0u8; PS];
    write_sqlite_db_header(&mut clean_del_db, PS, 1, false);
    assert_eq!(&clean_del_db[18..20], &[1, 1]);
    clean_del_db[100] = 0x0D;
    let wal_new1 = build_synthetic_wal_le(
        PS,
        0x5566_7788,
        0x99AA_BBCC,
        &[
            (1, 0, &mal_wal_db[0..PS]),
            (2, 0, &mal_wal_db[PS..2 * PS]),
            (3, 3, &mal_wal_db[2 * PS..3 * PS]),
        ],
    );
    let p_new1 = write_pair("wal_new1_delete_header", &clean_del_db, &wal_new1);
    check_file_entrypoints("new1_delete_header_with_wal", &p_new1);

    // 3f (NEW-2): 512 B-page [1, 1] main DB beside 65,536 B-page -wal with Page-1 DAG!
    let mut clean_512_del = vec![0u8; PS512];
    write_sqlite_db_header(&mut clean_512_del, PS512, 1, false);
    clean_512_del[100] = 0x0D;
    let p_new2 = write_pair("wal_new2_page_size_mismatch", &clean_512_del, &wal_new1);
    check_file_entrypoints("new2_wal_page_size_mismatch", &p_new2);

    // 3g (NEW-3, unix): Symlink in separate dir pointing to a WAL DB with Page-1 DAG in `<real>-wal`.
    #[cfg(unix)]
    {
        let real_dir = tmp.path().join("real_dir");
        let link_dir = tmp.path().join("link_dir");
        std::fs::create_dir(&real_dir).expect("mkdir real_dir");
        std::fs::create_dir(&link_dir).expect("mkdir link_dir");

        let real_db = real_dir.join("target.slt");
        let real_wal = real_dir.join("target.slt-wal");
        std::fs::write(&real_db, &clean_wal_db).expect("write real_db");
        std::fs::write(&real_wal, &wal_new1).expect("write real_wal");

        let link_db = link_dir.join("alias.slt");
        std::os::unix::fs::symlink(&real_db, &link_db).expect("create symlink");
        check_file_entrypoints("new3_unix_symlink_wal", &link_db);
    }
}

#[test]
fn regression_i5_new4_and_new6_maskpage_overlapping_leaf_cells_and_shared_overflow() {
    let tmp = tempfile::tempdir().expect("tempdir");

    // 4a (NEW-4): `maskPage` high-bit cell pointers (`ptr | 0x1000` on 4096 B page) hiding a DAG.
    const PS4K: usize = 4_096;
    let mut mask_db = vec![0u8; 3 * PS4K];
    write_sqlite_db_header(&mut mask_db[0..PS4K], PS4K, 3, false);
    write_sqlite_interior_page_generic(&mut mask_db[0..PS4K], 100, &[(2u32, 1u64)], 3);
    // Flip high bits (`0x1000`) on Page 1's cell pointer 0 (ignored by SQLite's `findCell` mask!).
    let raw_p0 = u16::from_be_bytes([mask_db[112], mask_db[113]]);
    let masked_p0 = raw_p0 | 0x1000;
    mask_db[112..114].copy_from_slice(&masked_p0.to_be_bytes());
    // Page 2 (0x05): DAG pointing 50x to Page 3, with high bits (`0xF000`) on every cell pointer!
    let p2_ch: Vec<(u32, u64)> = (1..=49u64).map(|k| (3u32, k)).collect();
    write_sqlite_interior_page_generic(&mut mask_db[PS4K..2 * PS4K], 0, &p2_ch, 3);
    for i in 0..49usize {
        let off = PS4K + 12 + i * 2;
        let ptr = u16::from_be_bytes([mask_db[off], mask_db[off + 1]]);
        mask_db[off..off + 2].copy_from_slice(&(ptr | 0xF000).to_be_bytes());
    }
    let rec_m = encode_sqlite_schema_record("table", &"M".repeat(3_500), "x", 0, None);
    write_sqlite_leaf_table_page(&mut mask_db[2 * PS4K..3 * PS4K], 0, &[(1, &rec_m)]);

    let mask_path = tmp.path().join("new4_maskpage.slt");
    std::fs::write(&mask_path, &mask_db).expect("write mask_db");
    assert_all_4_entrypoints_reject_fast(
        "new4_maskpage",
        &mask_db,
        &mask_path,
        "sqlite_schema B-tree DAG/cycle detected",
    );

    // 4b (NEW-6a): Strict-tree single-page 64 KiB `0x0D` overlapping leaf cell bomb
    // (10,000 cell pointers all pointing at the SAME 40,000-byte orphan-index cell!).
    const PS64K: usize = 65_536;
    let mut overlap_db = vec![0u8; PS64K];
    write_sqlite_db_header(&mut overlap_db, PS64K, 1, false);
    let big_rec = encode_sqlite_schema_record("table", &"O".repeat(40_000), "x", 0, None);
    let mut cell = Vec::with_capacity(big_rec.len() + 8);
    push_sqlite_varint(&mut cell, big_rec.len() as u64);
    push_sqlite_varint(&mut cell, 1);
    cell.extend_from_slice(&big_rec);
    let cell_off = PS64K - cell.len();
    let n_cells: usize = 10_000;
    assert!(108 + n_cells * 2 <= cell_off);
    overlap_db[100] = 0x0D;
    overlap_db[103..105].copy_from_slice(&(n_cells as u16).to_be_bytes());
    overlap_db[105..107].copy_from_slice(&(cell_off as u16).to_be_bytes());
    for i in 0..n_cells {
        let ptr_off = 108 + i * 2;
        overlap_db[ptr_off..ptr_off + 2].copy_from_slice(&(cell_off as u16).to_be_bytes());
    }
    overlap_db[cell_off..PS64K].copy_from_slice(&cell);

    let overlap_path = tmp.path().join("new6_overlapping_leaf_cells.slt");
    std::fs::write(&overlap_path, &overlap_db).expect("write overlap_db");
    assert_all_4_entrypoints_reject_fast(
        "new6_overlapping_leaf_cells",
        &overlap_db,
        &overlap_path,
        "overlapping or oversized cells",
    );

    // 4c (NEW-6b): Strict-tree `0x0D` shared overflow-chain bomb (ZERO `0x05` pages, ZERO
    // overlapping cells on Page 1, but 2 leaf cells share the same overflow page chain!).
    let mut shared_ovf_db = vec![0u8; 3 * PS4K];
    write_sqlite_db_header(&mut shared_ovf_db[0..PS4K], PS4K, 3, false);
    let ovf_rec = encode_sqlite_schema_record("table", &"S".repeat(6_000), "x", 0, None);
    let p_len = ovf_rec.len() as u64;
    let u = PS4K as u64;
    let x = u - 35;
    let m = ((u - 12) * 32 / 255) - 23;
    let k = m + ((p_len - m) % (u - 4));
    let local_len = if k <= x { k } else { m } as usize;

    let build_ovf_cell = |rowid: u64, first_ovfl_pg: u32| -> Vec<u8> {
        let mut c = Vec::with_capacity(local_len + 16);
        push_sqlite_varint(&mut c, p_len);
        push_sqlite_varint(&mut c, rowid);
        c.extend_from_slice(&ovf_rec[..local_len]);
        c.extend_from_slice(&first_ovfl_pg.to_be_bytes());
        c
    };
    let c1 = build_ovf_cell(1, 2);
    let c2 = build_ovf_cell(2, 2);
    // Ensure both cells fit strictly non-overlapping on Page 1 so ONLY the overflow-reuse check fires!
    assert!(108 + 4 + c1.len() + c2.len() < PS4K);
    let c1_off = PS4K - c1.len();
    let c2_off = c1_off - c2.len();
    shared_ovf_db[100] = 0x0D;
    shared_ovf_db[103..105].copy_from_slice(&2u16.to_be_bytes());
    shared_ovf_db[105..107].copy_from_slice(&(c2_off as u16).to_be_bytes());
    shared_ovf_db[108..110].copy_from_slice(&(c1_off as u16).to_be_bytes());
    shared_ovf_db[110..112].copy_from_slice(&(c2_off as u16).to_be_bytes());
    shared_ovf_db[c1_off..PS4K].copy_from_slice(&c1);
    shared_ovf_db[c2_off..c1_off].copy_from_slice(&c2);
    // Shared overflow chain: Page 2 -> Page 3 -> 0 (valid acyclic chain, but reused by both cells!).
    shared_ovf_db[PS4K..PS4K + 4].copy_from_slice(&3u32.to_be_bytes());
    shared_ovf_db[2 * PS4K..2 * PS4K + 4].copy_from_slice(&0u32.to_be_bytes());

    let shared_ovf_path = tmp.path().join("new6_shared_overflow.slt");
    std::fs::write(&shared_ovf_path, &shared_ovf_db).expect("write shared_ovf_db");
    assert_all_4_entrypoints_reject_fast(
        "new6_shared_overflow_chain",
        &shared_ovf_db,
        &shared_ovf_path,
        "overflow page cycle/reuse detected",
    );
}

#[test]
fn regression_i5_c1_i4_b3_valid_uncheckpointed_live_wal_and_forged_db_pages_bound() {
    let tmp = tempfile::tempdir().expect("tempdir");

    // 5a: Genuine live uncheckpointed 450-table WAL DB (main == 4096 B, writer_conn stays alive!).
    let db_450_path = tmp.path().join("live_450_tables.slt");
    let writer_450 = rusqlite::Connection::open(&db_450_path).expect("open 450-table WAL");
    let mut ddl_450 = String::from(
        "PRAGMA page_size = 4096;
         PRAGMA journal_mode = WAL;
         PRAGMA wal_autocheckpoint = 0;
         BEGIN;",
    );
    for i in 0..450usize {
        ddl_450.push_str(&format!(
            "CREATE TABLE wal_tbl_{i:03} (id INTEGER PRIMARY KEY, label TEXT NOT NULL, score REAL DEFAULT 0.0);"
        ));
    }
    ddl_450.push_str("COMMIT;");
    writer_450
        .execute_batch(&ddl_450)
        .expect("seed 450 uncheckpointed WAL tables");

    let mut wal_450_path = db_450_path.as_os_str().to_os_string();
    wal_450_path.push("-wal");
    assert_eq!(
        std::fs::metadata(&db_450_path)
            .expect("main 450 metadata")
            .len(),
        4096,
        "non-vacuity: main DB file must remain 4096 B (uncheckpointed)"
    );
    assert!(
        std::fs::metadata(&wal_450_path)
            .expect("wal 450 metadata")
            .len()
            > 100_000,
        "non-vacuity: -wal must hold uncheckpointed 450-table schema"
    );

    let from_slt_450 = inspect_slt_file(&db_450_path).expect("450-table live WAL must succeed");
    let from_file_450 = inspect_file(&db_450_path).expect("inspect_file 450-table WAL ok");
    assert_eq!(AssetInspection::Slt(from_slt_450.clone()), from_file_450);
    let SltInspection::Sqlite3(schema_450) = from_slt_450 else {
        panic!("expected Sqlite3");
    };
    assert_eq!(schema_450.size_bytes, 4096);
    assert_eq!(schema_450.page_size, 4096);
    assert_eq!(schema_450.tables.len(), 450);
    assert_eq!(schema_450.tables[0].name, "wal_tbl_000");
    assert_eq!(schema_450.tables[449].name, "wal_tbl_449");
    drop(writer_450);

    // 5b: Genuine live uncheckpointed 180-column wide table (> 10 KiB DDL with real multi-page
    // overflow chain inside `-wal`, main == 4096 B, writer_conn stays alive!).
    let db_wide_path = tmp.path().join("live_180_col_wide.slt");
    let writer_wide = rusqlite::Connection::open(&db_wide_path).expect("open 180-col WAL");
    let cols: Vec<String> = (0..180usize)
        .map(|i| format!("col_{i:03} TEXT NOT NULL DEFAULT 'default_value_padding_{i:03}'"))
        .collect();
    let wide_create = format!("CREATE TABLE wide_unckpt ({});", cols.join(", "));
    assert!(
        wide_create.len() > 10_240,
        "non-vacuity: DDL must exceed 10 KiB (was {} B)",
        wide_create.len()
    );
    let wide_batch = format!(
        "PRAGMA page_size = 4096;
         PRAGMA journal_mode = WAL;
         PRAGMA wal_autocheckpoint = 0;
         BEGIN;
         {wide_create}
         COMMIT;"
    );
    writer_wide
        .execute_batch(&wide_batch)
        .expect("seed 180-col uncheckpointed WAL table");

    let mut wal_wide_path = db_wide_path.as_os_str().to_os_string();
    wal_wide_path.push("-wal");
    assert_eq!(
        std::fs::metadata(&db_wide_path)
            .expect("main wide metadata")
            .len(),
        4096,
        "non-vacuity: main DB file must remain 4096 B (uncheckpointed)"
    );
    assert!(
        std::fs::metadata(&wal_wide_path)
            .expect("wal wide metadata")
            .len()
            > 10_240,
        "non-vacuity: -wal must hold >10 KiB overflowed DDL"
    );

    let from_slt_wide = inspect_slt_file(&db_wide_path).expect("180-col live WAL must succeed");
    let from_file_wide = inspect_file(&db_wide_path).expect("inspect_file 180-col WAL ok");
    assert_eq!(AssetInspection::Slt(from_slt_wide.clone()), from_file_wide);
    let SltInspection::Sqlite3(schema_wide) = from_slt_wide else {
        panic!("expected Sqlite3");
    };
    assert_eq!(schema_wide.size_bytes, 4096);
    assert_eq!(schema_wide.page_size, 4096);
    assert_eq!(schema_wide.tables.len(), 1);
    assert_eq!(schema_wide.tables[0].name, "wide_unckpt");
    assert_eq!(schema_wide.tables[0].columns.len(), 180);
    assert_eq!(schema_wide.tables[0].columns[0].name, "col_000");
    assert_eq!(schema_wide.tables[0].columns[179].name, "col_179");
    drop(writer_wide);

    // 5c: Adversarial 16 KiB main DB + forged 1-frame `-wal` declaring `db_size_after = u32::MAX`
    // must NOT inflate `SQLITE_LIMIT_LENGTH` beyond physically-verified bytes (16 KiB + 4 KiB = 20 KiB)!
    const PS4K: usize = 4_096;
    let mut forged_main = vec![0u8; 4 * PS4K];
    write_sqlite_db_header(&mut forged_main[0..PS4K], PS4K, 4, true);
    forged_main[100] = 0x0D;
    // Frame 1 overrides Page 1 with a 30 KiB DDL record (fits under 64 KiB if forged db_pages inflated
    // SQLITE_LIMIT_LENGTH, but MUST fail under physically-bounded 20,480 B SQLITE_LIMIT_LENGTH!).
    let mut forged_p1 = vec![0u8; PS4K];
    write_sqlite_db_header(&mut forged_p1, PS4K, 4, true);
    let mut serials = Vec::new();
    push_sqlite_varint(&mut serials, 5 * 2 + 13);
    push_sqlite_varint(&mut serials, 30_000u64 * 2 + 13); // 30 KiB name (> 20,480 B physical bound!)
    push_sqlite_varint(&mut serials, 15);
    push_sqlite_varint(&mut serials, 8);
    push_sqlite_varint(&mut serials, 0);
    let rec_hdr_len = serials.len() + 1;
    let total_payload_len = (rec_hdr_len as u64) + 5 + 30_000 + 1;
    let u = PS4K as u64;
    let x = u - 35;
    let m = ((u - 12) * 32 / 255) - 23;
    let k = m + ((total_payload_len - m) % (u - 4));
    let local_len = if k <= x { k } else { m } as usize;
    let mut local_payload = vec![b'F'; local_len];
    let mut prefix = Vec::new();
    push_sqlite_varint(&mut prefix, rec_hdr_len as u64);
    prefix.extend_from_slice(&serials);
    prefix.extend_from_slice(b"table");
    local_payload[..prefix.len()].copy_from_slice(&prefix);
    let mut fcell = Vec::with_capacity(local_len + 16);
    push_sqlite_varint(&mut fcell, total_payload_len);
    push_sqlite_varint(&mut fcell, 1);
    fcell.extend_from_slice(&local_payload);
    fcell.extend_from_slice(&2u32.to_be_bytes());
    let fcell_start = PS4K - fcell.len();
    forged_p1[100] = 0x0D;
    forged_p1[103..105].copy_from_slice(&1u16.to_be_bytes());
    forged_p1[105..107].copy_from_slice(&(fcell_start as u16).to_be_bytes());
    forged_p1[108..110].copy_from_slice(&(fcell_start as u16).to_be_bytes());
    forged_p1[fcell_start..PS4K].copy_from_slice(&fcell);

    let forged_wal =
        build_synthetic_wal_le(PS4K, 0x6677_8899, 0xAABB_CCDD, &[(1, u32::MAX, &forged_p1)]);
    let forged_path = tmp.path().join("forged_db_pages_u32_max.slt");
    std::fs::write(&forged_path, &forged_main).expect("write forged_main");
    let mut forged_wal_path = forged_path.as_os_str().to_os_string();
    forged_wal_path.push("-wal");
    std::fs::write(&forged_wal_path, &forged_wal).expect("write forged_wal");

    // The slt unit tests check the exact SQLite length limit for this page layout.
    let err = inspect_slt_file(&forged_path)
        .expect_err("forged db_size_after=u32::MAX must not inflate SQLITE_LIMIT_LENGTH");
    assert!(
        matches!(err, FormatError::SqliteError(_)),
        "expected SqliteError (string/blob too big or corrupt), got {err:?}"
    );
}

#[test]
fn regression_i5_c1_i4_b4_header_version_bytes_and_file_strict_parity() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let seed_path = tmp.path().join("seed_b4.slt");
    {
        let conn = rusqlite::Connection::open(&seed_path).expect("open seed_b4");
        conn.execute_batch(
            "PRAGMA page_size = 4096;
             PRAGMA journal_mode = DELETE;
             CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT NOT NULL);
             INSERT INTO items VALUES (1, 'albion');",
        )
        .expect("seed b4 db");
    }
    let base_bytes = std::fs::read(&seed_path).expect("read seed_b4");

    // All read_version <= 2 pairs (regardless of write_version 0..=255) MUST succeed identically
    // on bytes and on-disk files, matching `lockBtree` (`sqlite3.c:76083-76114`).
    for (w, r) in [
        (0u8, 0u8),
        (0, 2),
        (1, 1),
        (1, 2),
        (2, 0),
        (2, 1),
        (2, 2),
        (3, 0),
        (3, 1),
        (3, 2),
        (255, 1),
        (255, 2),
    ] {
        let mut variant = base_bytes.clone();
        variant[18] = w;
        variant[19] = r;
        let var_path = tmp.path().join(format!("b4_ok_{w}_{r}.slt"));
        std::fs::write(&var_path, &variant).expect("write ok variant");

        let from_bytes = inspect_slt_bytes(&variant)
            .unwrap_or_else(|e| panic!("inspect_slt_bytes([{w}, {r}]) failed: {e:?}"));
        let from_file = inspect_slt_file(&var_path)
            .unwrap_or_else(|e| panic!("inspect_slt_file([{w}, {r}]) failed: {e:?}"));
        assert_eq!(
            from_bytes, from_file,
            "[{w}, {r}] inspect_slt_bytes vs inspect_slt_file parity mismatch"
        );
        assert_eq!(
            inspect_bytes(&variant, Some("test.slt")).expect("inspect_bytes ok"),
            inspect_file(&var_path).expect("inspect_file ok"),
            "[{w}, {r}] inspect_bytes vs inspect_file parity mismatch"
        );
        let SltInspection::Sqlite3(schema) = from_bytes else {
            panic!("[{w}, {r}] expected Sqlite3");
        };
        assert_eq!(schema.tables.len(), 1);
        assert_eq!(schema.tables[0].name, "items");
        assert_eq!(schema.tables[0].row_count, Some(1));
    }

    // All read_version >= 3 pairs MUST fail identically with SqliteError on both bytes and file.
    for (w, r) in [(0u8, 3u8), (1, 3), (2, 3), (3, 3), (255, 3), (255, 255)] {
        let mut variant = base_bytes.clone();
        variant[18] = w;
        variant[19] = r;
        let var_path = tmp.path().join(format!("b4_err_{w}_{r}.slt"));
        std::fs::write(&var_path, &variant).expect("write err variant");

        let err_bytes = inspect_slt_bytes(&variant)
            .expect_err(&format!("[{w}, {r}] inspect_slt_bytes must reject"));
        let err_file = inspect_slt_file(&var_path)
            .expect_err(&format!("[{w}, {r}] inspect_slt_file must reject"));
        assert!(
            matches!(err_bytes, FormatError::SqliteError(_)),
            "[{w}, {r}] expected SqliteError from bytes, got {err_bytes:?}"
        );
        assert!(
            matches!(err_file, FormatError::SqliteError(_)),
            "[{w}, {r}] expected SqliteError from file, got {err_file:?}"
        );
    }
}

#[test]
fn regression_i5_r2_i4_nb1_zip_16_shifted_bogus_eocds_no_eager_vec_alloc() {
    use std::time::{Duration, Instant};

    // 7a: 16 shifted bogus standard EOCDs (`total_entries = 65_534`) over 4 MiB non-PK\x01\x02
    // buffer must short-circuit with zero `Vec` allocation before scanning.
    let payload_len = 4 * 1024 * 1024usize;
    let mut std_buf = vec![0xAAu8; payload_len];
    for k in 0..16usize {
        let cd_offset = (k * 46) as u32;
        let cd_size = (payload_len - k * 46) as u32;
        let comment_len = ((15 - k) * 22) as u16;
        std_buf.extend_from_slice(&ZIP_EOCD_SIG);
        std_buf.extend_from_slice(&0u16.to_le_bytes());
        std_buf.extend_from_slice(&0u16.to_le_bytes());
        std_buf.extend_from_slice(&65_534u16.to_le_bytes());
        std_buf.extend_from_slice(&65_534u16.to_le_bytes());
        std_buf.extend_from_slice(&cd_size.to_le_bytes());
        std_buf.extend_from_slice(&cd_offset.to_le_bytes());
        std_buf.extend_from_slice(&comment_len.to_le_bytes());
    }

    let t0 = Instant::now();
    for _ in 0..16 {
        let err = parse_zip_archive(&std_buf)
            .expect_err("16 shifted bogus standard EOCDs must reject immediately");
        assert!(
            matches!(
                err,
                FormatError::CorruptArchive {
                    context: "zip.cd.entry.sig",
                    ..
                }
            ),
            "expected CorruptArchive(zip.cd.entry.sig), got {err:?}"
        );
    }
    assert!(
        t0.elapsed() < Duration::from_millis(50),
        "16x standard bogus EOCD runs took too long: {:?}",
        t0.elapsed()
    );

    // 7b: 16 shifted bogus ZIP64 EOCDs (`total_entries = 80_000`) over 4 MiB non-PK\x01\x02 buffer.
    const Z64_BUNDLE_LEN: usize = 56 + 20 + 22;
    let mut z64_buf = vec![0xAAu8; payload_len];
    for k in 0..16usize {
        let z64_pos = z64_buf.len() as u64;
        let cd_offset = (k * 46) as u64;
        let cd_size = (payload_len - k * 46) as u64;
        let comment_len = ((15 - k) * Z64_BUNDLE_LEN) as u16;

        // 56-byte ZIP64 EOCD record
        z64_buf.extend_from_slice(&ZIP64_EOCD_RECORD_SIG);
        z64_buf.extend_from_slice(&44u64.to_le_bytes());
        z64_buf.extend_from_slice(&45u16.to_le_bytes());
        z64_buf.extend_from_slice(&45u16.to_le_bytes());
        z64_buf.extend_from_slice(&0u32.to_le_bytes());
        z64_buf.extend_from_slice(&0u32.to_le_bytes());
        z64_buf.extend_from_slice(&80_000u64.to_le_bytes());
        z64_buf.extend_from_slice(&80_000u64.to_le_bytes());
        z64_buf.extend_from_slice(&cd_size.to_le_bytes());
        z64_buf.extend_from_slice(&cd_offset.to_le_bytes());

        // 20-byte ZIP64 EOCD locator
        z64_buf.extend_from_slice(&ZIP64_EOCD_LOCATOR_SIG);
        z64_buf.extend_from_slice(&0u32.to_le_bytes());
        z64_buf.extend_from_slice(&z64_pos.to_le_bytes());
        z64_buf.extend_from_slice(&1u32.to_le_bytes());

        // 22-byte standard EOCD pointing to ZIP64 via sentinels
        z64_buf.extend_from_slice(&ZIP_EOCD_SIG);
        z64_buf.extend_from_slice(&0u16.to_le_bytes());
        z64_buf.extend_from_slice(&0u16.to_le_bytes());
        z64_buf.extend_from_slice(&u16::MAX.to_le_bytes());
        z64_buf.extend_from_slice(&u16::MAX.to_le_bytes());
        z64_buf.extend_from_slice(&u32::MAX.to_le_bytes());
        z64_buf.extend_from_slice(&u32::MAX.to_le_bytes());
        z64_buf.extend_from_slice(&comment_len.to_le_bytes());
    }

    let t1 = Instant::now();
    for _ in 0..16 {
        let err = parse_zip_archive(&z64_buf)
            .expect_err("16 shifted bogus ZIP64 EOCDs must reject immediately");
        assert!(
            matches!(
                err,
                FormatError::CorruptArchive {
                    context: "zip.cd.entry.sig",
                    ..
                }
            ),
            "expected CorruptArchive(zip.cd.entry.sig) for ZIP64, got {err:?}"
        );
    }
    assert!(
        t1.elapsed() < Duration::from_millis(50),
        "16x ZIP64 bogus EOCD runs took too long: {:?}",
        t1.elapsed()
    );

    // 7c: Valid 0-entry empty ZIP, valid 0-entry empty ZIP64, and valid 128-entry ZIP (> 64 cap).
    let empty_zip = build_synthetic_zip(&[], "", false).expect("build empty zip");
    assert_eq!(empty_zip.len(), 22);
    let parsed_empty = parse_zip_archive(&empty_zip).expect("parse empty zip");
    assert_eq!(parsed_empty.total_entries, 0);
    assert!(parsed_empty.entries.is_empty());

    let empty_zip64 = build_synthetic_zip(&[], "", true).expect("build empty zip64");
    let parsed_empty64 = parse_zip_archive(&empty_zip64).expect("parse empty zip64");
    assert_eq!(parsed_empty64.total_entries, 0);
    assert!(parsed_empty64.is_zip64);

    let names: Vec<String> = (0..128usize)
        .map(|i| format!("assets/item_{i:03}.bin"))
        .collect();
    let specs: Vec<SyntheticZipEntry<'_>> = names
        .iter()
        .map(|name| SyntheticZipEntry {
            name: name.as_str(),
            method: 0,
            general_purpose_flags: 0x0800,
            payload: b"ok",
            uncompressed_size: 2,
            crc32: 0,
        })
        .collect();
    let zip_128 =
        build_synthetic_zip(&specs, "128-entry valid archive", false).expect("build 128-entry zip");
    let parsed_128 = parse_zip_archive(&zip_128).expect("parse 128-entry zip");
    assert_eq!(parsed_128.total_entries, 128);
    assert_eq!(parsed_128.entries[0].name, "assets/item_000.bin");
    assert_eq!(parsed_128.entries[127].name, "assets/item_127.bin");
}

#[test]
fn texture_lists_point_their_sizes_at_the_mip_table() {
    // 2 slices of 8x8 BC1 with 2 mips: 32 and 8 bytes. The mip table starts at 56 + 12 * 3.
    let spec = SwatchBinSpec {
        width: 8,
        height: 8,
        depth: 1,
        mip_count: 2,
        array_size: 2,
        dxgi_format: DxgiFormat::Bc1Unorm,
        is_cubemap: false,
        guid: Some([0xEE; 16]),
    };
    let file = encode_swatchbin_grub_pc(&spec, &[0; 80]).unwrap();
    let guid = file.windows(16).position(|w| w == [0xEE; 16]).unwrap();
    let first = guid - 8 + 56;
    let words: Vec<i32> = (first..first + 80)
        .step_by(4)
        .map(|at| i32::from_le_bytes(file[at..at + 4].try_into().unwrap()))
        .collect();
    #[rustfmt::skip]
    let expected = [
        64, 68, 0,
        88, 80, 0,
        112, -1, 32,
        0, 104, 8,
        32, 116, 32,
        40, 128, 8,
        72, -1,
    ];
    assert_eq!(words, expected);
    assert_eq!(parse_swatchbin(&file, false).unwrap().array_size, 2);
}

#[test]
fn a_minizip_far_larger_than_its_tables_is_inspected_from_its_start() {
    let entry = SyntheticMiniZipEntry {
        data: &[7; 5],
        uncompressed_size: 5,
        method: 0,
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big.minizip");
    std::fs::write(&path, build_synthetic_minizip(101, 16, &[1], &[entry])).unwrap();
    // The rest is a hole, so the file takes no room on the disk.
    let size = 1u64 << 33;
    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    if file.set_len(size).is_err() {
        return; // A file system without holes or with less room.
    }
    let AssetInspection::MiniZip(found) = inspect_file(&path).unwrap() else {
        panic!("not a minizip");
    };
    assert_eq!((found.entries.len(), found.total_bytes as u64), (1, size));
}
