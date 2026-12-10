//! `fablex mesh info | survey | survey-diff | check` on synthetic bundles built in code.
//! No game files: every bundle comes from `GrubBundleBuilder`.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use fablex_cli::mesh::decode::DecodeOutcome;
use fablex_cli::mesh::info::build_report_with;
use fablex_cli::mesh::model::{
    Aabb, Bone, Influence, MaterialBinding, MeshModel, MeshPart, Semantic, Skeleton, VertexLayout,
};
use fablex_cli::schemas::{SchemaKind, SchemaSuite};
use forzatech_formats::archive::{build_synthetic_zip, SyntheticZipEntry};
use forzatech_formats::{Endianness, GrubBundle, GrubBundleBuilder};
use serde_json::Value;
use tempfile::TempDir;

/// Marker bytes inside blob payloads: must never show up in a survey.
const PAYLOAD_MARKER: &[u8] = b"PAYLOAD-MARKER-7f3a";
/// Name stored in metadata: allowed in `mesh info`, never in a survey.
const SECRET_NAME: &str = "secret_mesh_name_c41d";

fn fablex() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fablex"))
}

fn run(args: &[&str], paths: &[&Path]) -> Output {
    let mut cmd = Command::new(fablex());
    cmd.args(args);
    for p in paths {
        cmd.arg(p);
    }
    cmd.output().expect("run fablex")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn payload() -> Vec<u8> {
    let mut v = PAYLOAD_MARKER.to_vec();
    v.extend_from_slice(&[0u8; 32]);
    v
}

fn model_bundle(modl_minor: u8, extra_tag: Option<[u8; 4]>) -> Vec<u8> {
    let mut b = GrubBundleBuilder::new_v1_1(Endianness::Little);
    b.add_blob(
        *b"Modl",
        1,
        modl_minor,
        payload(),
        &[(*b"Name", 0, SECRET_NAME.as_bytes())],
    );
    b.add_blob(*b"Skel", 1, 0, payload(), &[]);
    b.add_blob(
        *b"Mesh",
        1,
        12,
        payload(),
        &[(*b"Name", 0, b"part_a"), (*b"LODs", 2, &[1])],
    );
    b.add_blob(*b"VLay", 1, 1, payload(), &[]);
    if let Some(tag) = extra_tag {
        b.add_blob(tag, 3, 0, payload(), &[]);
    }
    b.build().expect("build bundle")
}

fn crc32(data: &[u8]) -> u32 {
    let mut h = 0xFFFF_FFFFu32;
    for &byte in data {
        h ^= u32::from(byte);
        for _ in 0..8 {
            h = if h & 1 != 0 {
                (h >> 1) ^ 0xEDB8_8320
            } else {
                h >> 1
            };
        }
    }
    !h
}

fn validate(kind: SchemaKind, v: &Value) {
    let suite = SchemaSuite::compile().expect("schemas compile");
    let errors = suite.validate(kind, v);
    assert!(
        errors.is_empty(),
        "{kind:?} schema errors: {errors:#?}\n{v:#}"
    );
}

// ---------------------------------------------------------------------------------------------
// mesh info
// ---------------------------------------------------------------------------------------------

#[test]
fn info_reports_blob_table_and_not_decoded() {
    let tmp = TempDir::new().unwrap();
    let file = tmp.path().join("body.modelbin");
    fs::write(&file, model_bundle(4, Some(*b"Zzzz"))).unwrap();

    let out = run(&["mesh", "info", "--json"], &[&file]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    validate(SchemaKind::MeshInfo, &v);
    assert_eq!(v["bundle"]["version"], "1.1");
    assert_eq!(v["bundle"]["endian"], "little");
    assert_eq!(v["blobs"].as_array().unwrap().len(), 5);
    assert_eq!(v["blobs"][0]["tag"], "Modl");
    assert_eq!(v["blobs"][0]["version"], "1.4");
    assert_eq!(v["blobs"][0]["name"], SECRET_NAME);
    assert_eq!(v["blobs"][2]["metadata"][1]["tag"], "LODs");
    assert_eq!(v["blobs"][2]["metadata"][1]["version"], 2);
    assert_eq!(v["tag_counts"]["Mesh"], 1);
    assert_eq!(v["unknown_tags"], serde_json::json!(["Zzzz"]));
    assert_eq!(v["decoded"]["status"], "not_decoded");
    assert!(v["decoded"]["reason"]
        .as_str()
        .unwrap()
        .contains("Modl v1.4"));

    let text = run(&["mesh", "info"], &[&file]);
    assert!(text.status.success());
    let t = stdout(&text);
    assert!(t.contains("'Grub' v1.1"), "{t}");
    assert!(t.contains("Zzzz?"), "unknown tag marked: {t}");
    assert!(t.contains("not decoded"), "{t}");
}

#[test]
fn info_reads_archive_member_and_rejects_garbage() {
    let tmp = TempDir::new().unwrap();
    let bundle = model_bundle(4, None);
    let zip = build_synthetic_zip(
        &[SyntheticZipEntry {
            name: "Media/Cars/body.modelbin",
            method: 0,
            general_purpose_flags: 0x0800,
            payload: &bundle,
            uncompressed_size: bundle.len() as u64,
            crc32: crc32(&bundle),
        }],
        "",
        false,
    )
    .unwrap();
    let zip_path = tmp.path().join("models.zip");
    fs::write(&zip_path, zip).unwrap();
    let out = run(
        &[
            "mesh",
            "info",
            "--json",
            "--entry",
            "Media/Cars/body.modelbin",
        ],
        &[&zip_path],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    validate(SchemaKind::MeshInfo, &v);
    assert_eq!(v["entry"], "Media/Cars/body.modelbin");

    let bad = tmp.path().join("bad.modelbin");
    fs::write(&bad, b"nope nope nope nope").unwrap();
    let out = run(&["mesh", "info"], &[&bad]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not a readable model bundle"));
}

#[test]
fn inspect_points_at_mesh_info() {
    let tmp = TempDir::new().unwrap();
    let file = tmp.path().join("body.modelbin");
    fs::write(&file, model_bundle(4, None)).unwrap();
    let out = run(&["inspect"], &[&file]);
    assert!(out.status.success());
    assert!(
        stdout(&out).contains("fablex mesh info"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn decoded_info_shape_matches_schema() {
    let bytes = model_bundle(4, None);
    let bundle = GrubBundle::parse(&bytes).unwrap();
    let model = MeshModel {
        meshes: vec![MeshPart {
            name: "part_a".into(),
            lod_mask: 1,
            material: 0,
            layout: VertexLayout::from_triples(&[
                (Semantic::Position, 0, "R32G32B32_FLOAT"),
                (Semantic::TexCoord, 0, "R16G16_FLOAT"),
            ]),
            positions: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            uv_sets: vec![vec![[0.0; 2]; 3]],
            indices: vec![0, 1, 2],
            skin: Some(vec![
                vec![Influence {
                    bone: 0,
                    weight: 1.0
                }];
                3
            ]),
            bounds: Some(Aabb {
                min: [0.0; 3],
                max: [1.0, 1.0, 0.0],
            }),
            ..MeshPart::default()
        }],
        skeleton: Some(Skeleton {
            bones: vec![Bone {
                name: "root".into(),
                parent: None,
            }],
        }),
        materials: vec![MaterialBinding {
            name: "paint".into(),
            expected_layout: None,
        }],
        morph_targets: vec!["smile".into()],
    };
    let report = build_report_with("x.modelbin", None, &bundle, DecodeOutcome::Decoded(model));
    let v = serde_json::to_value(&report).unwrap();
    validate(SchemaKind::MeshInfo, &v);
    assert_eq!(v["decoded"]["status"], "decoded");
    assert_eq!(v["decoded"]["meshes"][0]["vertex_count"], 3);
    assert_eq!(v["decoded"]["meshes"][0]["triangle_count"], 1);
    assert_eq!(
        v["decoded"]["meshes"][0]["vertex_layout"][1]["semantic"],
        "tex_coord"
    );
    assert_eq!(v["decoded"]["skeleton"]["bone_count"], 1);
}

// ---------------------------------------------------------------------------------------------
// mesh survey
// ---------------------------------------------------------------------------------------------

/// A small tree: two Modl versions, an unknown tag, a corrupt file, a zip member,
/// an encrypted zip member, and files that are not candidates.
fn synthetic_tree(root: &Path) {
    let cars = root.join("Media/Cars");
    let chars = root.join("Media/Characters");
    fs::create_dir_all(&cars).unwrap();
    fs::create_dir_all(&chars).unwrap();
    fs::write(cars.join("a.modelbin"), model_bundle(4, None)).unwrap();
    fs::write(cars.join("b.MODELBIN"), model_bundle(4, Some(*b"Zzzz"))).unwrap();
    fs::write(chars.join("c.modelbin"), model_bundle(5, None)).unwrap();
    fs::write(chars.join("broken.modelbin"), b"burG\x01\x01").unwrap();
    fs::write(chars.join("readme.txt"), b"not a model").unwrap();
    let mut material = GrubBundleBuilder::new_v1_1(Endianness::Little);
    material.add_blob(*b"MatI", 1, 0, payload(), &[]);
    fs::write(chars.join("skin.materialbin"), material.build().unwrap()).unwrap();

    let inner = model_bundle(4, None);
    let zip = build_synthetic_zip(
        &[
            SyntheticZipEntry {
                name: "Media/Props/d.modelbin",
                method: 0,
                general_purpose_flags: 0x0800,
                payload: &inner,
                uncompressed_size: inner.len() as u64,
                crc32: crc32(&inner),
            },
            SyntheticZipEntry {
                name: "Media/Props/e.modelbin",
                method: 22,
                general_purpose_flags: 0x0800,
                payload: b"ENCRYPTED",
                uncompressed_size: 64,
                crc32: 0x1234_5678,
            },
            SyntheticZipEntry {
                name: "Media/Props/notes.txt",
                method: 0,
                general_purpose_flags: 0x0800,
                payload: b"hello",
                uncompressed_size: 5,
                crc32: crc32(b"hello"),
            },
        ],
        "",
        false,
    )
    .unwrap();
    fs::write(root.join("props.zip"), zip).unwrap();
}

fn survey_json(root: &Path, extra: &[&str]) -> (String, Value) {
    let mut args = vec!["mesh", "survey", "--json"];
    args.extend_from_slice(extra);
    let out = run(&args, &[root]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = stdout(&out);
    let v: Value = serde_json::from_str(&text).unwrap();
    validate(SchemaKind::MeshSurvey, &v);
    (text, v)
}

#[test]
fn survey_counts_tags_versions_and_failures() {
    let tmp = TempDir::new().unwrap();
    synthetic_tree(tmp.path());
    let (_, v) = survey_json(tmp.path(), &["--label", "synthetic"]);
    assert_eq!(v["label"], "synthetic");
    let t = &v["totals"];
    assert_eq!(t["files_seen"], 7);
    assert_eq!(t["candidates"], 6, "4 loose + 2 zip members");
    assert_eq!(t["bundles_parsed"], 4);
    assert_eq!(t["parse_failures"], 2);
    assert_eq!(t["archives_opened"], 1);
    assert_eq!(t["archive_members"], 2);
    assert_eq!(v["bundle_versions"]["1.1"], 4);
    assert_eq!(v["endianness"]["little"], 4);
    assert_eq!(v["blob_tags"]["Modl"]["count"], 4);
    assert_eq!(v["blob_tags"]["Modl"]["bundles"], 4);
    assert_eq!(v["blob_tags"]["Modl"]["versions"]["1.4"], 3);
    assert_eq!(v["blob_tags"]["Modl"]["versions"]["1.5"], 1);
    assert_eq!(v["blob_tags"]["Modl"]["known"], true);
    assert_eq!(v["blob_tags"]["Zzzz"]["known"], false);
    assert_eq!(v["blob_tags"]["Zzzz"]["versions"]["3.0"], 1);
    assert_eq!(v["metadata_tags"]["Name"]["count"], 8);
    assert_eq!(v["metadata_tags"]["LODs"]["versions"]["2"], 4);
    assert_eq!(v["failures"]["truncated"], 1);
    assert_eq!(v["failures"]["encrypted"], 1);
    assert_eq!(v["extensions"]["modelbin"], 6);
    assert_eq!(v["decoded"]["bundles_decoded"], 0);
    assert_eq!(
        v["decoded"]["not_decoded"]["no decoder for Modl v1.4 yet"],
        3
    );
    assert!(v.get("paths").is_none(), "paths only with --paths");
    assert_eq!(
        v["blob_tags"].get("MatI"),
        None,
        "materialbin skipped by default"
    );

    let (_, all) = survey_json(tmp.path(), &["--all-grub", "--no-archives"]);
    assert_eq!(all["blob_tags"]["MatI"]["count"], 1);
    assert_eq!(all["extensions"]["materialbin"], 1);
    assert_eq!(all["totals"]["archives_opened"], 0);
    assert_eq!(
        all["decoded"]["not_decoded"]["the bundle has no Modl blob, so it is not a model"],
        1
    );
}

#[test]
fn survey_is_deterministic_and_carries_no_asset_bytes() {
    let tmp = TempDir::new().unwrap();
    synthetic_tree(tmp.path());
    let (a, _) = survey_json(tmp.path(), &[]);
    let (b, _) = survey_json(tmp.path(), &[]);
    assert_eq!(a, b, "same tree, same report");

    let marker = String::from_utf8_lossy(PAYLOAD_MARKER);
    for text in [&a, &survey_json(tmp.path(), &["--paths"]).0] {
        assert!(!text.contains(&*marker), "payload bytes leaked");
        assert!(!text.contains(SECRET_NAME), "metadata contents leaked");
        assert!(!text.contains("part_a"), "metadata contents leaked");
    }
    assert!(!a.contains("Media/"), "no paths without --paths");
    assert!(!a.contains(&tmp.path().display().to_string()));

    let (_, with_paths) = survey_json(tmp.path(), &["--paths"]);
    let paths = with_paths["paths"].as_array().unwrap();
    assert_eq!(paths.len(), 6);
    assert!(paths
        .iter()
        .any(|p| p["path"] == "props.zip!Media/Props/e.modelbin" && p["result"] == "encrypted"));
    assert!(paths
        .iter()
        .any(|p| p["path"] == "Media/Characters/broken.modelbin" && p["result"] == "truncated"));
}

#[test]
fn survey_caps_distinct_tags_so_crafted_files_cannot_smuggle_data() {
    let tmp = TempDir::new().unwrap();
    let mut b = GrubBundleBuilder::new_v1_1(Endianness::Little);
    b.add_blob(*b"Modl", 1, 4, vec![], &[]);
    for i in 0..400u32 {
        let tag = [
            b'q',
            b'A' + (i / 26 / 26 % 26) as u8,
            b'A' + (i / 26 % 26) as u8,
            b'A' + (i % 26) as u8,
        ];
        b.add_blob(tag, 1, 0, vec![], &[]);
    }
    fs::write(tmp.path().join("crafted.modelbin"), b.build().unwrap()).unwrap();
    let (_, v) = survey_json(tmp.path(), &[]);
    let tags = v["blob_tags"].as_object().unwrap();
    assert!(tags.len() <= 257, "{} keys", tags.len());
    assert!(tags["other"]["count"].as_u64().unwrap() > 0);
}

#[test]
fn survey_writes_out_file_and_text() {
    let tmp = TempDir::new().unwrap();
    synthetic_tree(tmp.path());
    let out_file = tmp.path().join("report.json");
    let out = run(&["mesh", "survey", "--out"], &[&out_file, tmp.path()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let t = stdout(&out);
    assert!(t.contains("Blob tags:"), "{t}");
    assert!(t.contains("JSON report written to"), "{t}");
    let v: Value = serde_json::from_str(&fs::read_to_string(&out_file).unwrap()).unwrap();
    validate(SchemaKind::MeshSurvey, &v);
}

#[test]
fn survey_diff_lists_changed_counters() {
    let tmp = TempDir::new().unwrap();
    let a_dir = tmp.path().join("a");
    let b_dir = tmp.path().join("b");
    fs::create_dir_all(&a_dir).unwrap();
    fs::create_dir_all(&b_dir).unwrap();
    fs::write(a_dir.join("x.modelbin"), model_bundle(4, None)).unwrap();
    fs::write(b_dir.join("x.modelbin"), model_bundle(5, Some(*b"Mrph"))).unwrap();
    let a_json = tmp.path().join("a.json");
    let b_json = tmp.path().join("b.json");
    assert!(run(
        &["mesh", "survey", "--label", "patch 1", "--out"],
        &[&a_json, &a_dir]
    )
    .status
    .success());
    assert!(run(
        &["mesh", "survey", "--label", "patch 2", "--out"],
        &[&b_json, &b_dir]
    )
    .status
    .success());

    let out = run(&["mesh", "survey-diff", "--json"], &[&a_json, &b_json]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let d: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(d["a_label"], "patch 1");
    let changes = d["changes"].as_array().unwrap();
    let find = |k: &str| changes.iter().find(|c| c["key"] == k).cloned();
    assert_eq!(find("blob_tags/Modl/versions/1.4").unwrap()["b"], 0);
    assert_eq!(find("blob_tags/Modl/versions/1.5").unwrap()["a"], 0);
    assert_eq!(find("blob_tags/Mrph/count").unwrap()["b"], 1);
    assert!(
        find("blob_tags/Modl/count").is_none(),
        "unchanged counters are left out"
    );

    let text = stdout(&run(&["mesh", "survey-diff"], &[&a_json, &b_json]));
    assert!(text.contains("patch 1 -> patch 2"), "{text}");
    assert!(text.contains("+ blob_tags/Mrph/count: 0 -> 1"), "{text}");

    let same = run(&["mesh", "survey-diff"], &[&a_json, &a_json]);
    assert!(stdout(&same).contains("No differences."));

    let bogus = tmp.path().join("bogus.json");
    fs::write(&bogus, "{\"report\":\"other\"}").unwrap();
    assert!(!run(&["mesh", "survey-diff"], &[&a_json, &bogus])
        .status
        .success());
}

// ---------------------------------------------------------------------------------------------
// mesh check and fablex check
// ---------------------------------------------------------------------------------------------

fn write_mod(mods: &Path, id: &str, asset: &str, bytes: &[u8]) {
    let dir = mods.join(id);
    let file = dir.join("assets").join(asset);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(
        dir.join("manifest.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "schema_version": 1,
            "mod_id": id,
            "name": id,
            "version": "1.0.0",
            "abi_version": "0.2",
            "tiers": { "assets": true }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(file, bytes).unwrap();
}

#[test]
fn check_flags_case_only_path_clash_between_mods() {
    let tmp = TempDir::new().unwrap();
    let mods = tmp.path().join("FableExtMods");
    write_mod(
        &mods,
        "body_a",
        "Media/Characters/Body.modelbin",
        &model_bundle(4, None),
    );
    write_mod(
        &mods,
        "body_b",
        "media/characters/body.modelbin",
        &model_bundle(4, None),
    );

    let out = run(&["check", "--json"], &[&mods]);
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let diags = v["diagnostics"].as_array().unwrap();
    let hit = diags
        .iter()
        .find(|d| d["code"] == "FX-E233")
        .unwrap_or_else(|| panic!("no FX-E233 in {diags:#?}"));
    assert_eq!(hit["severity"], "warning");
    assert_eq!(hit["mods"], serde_json::json!(["body_a", "body_b"]));
    assert!(out.status.success(), "a warning alone does not fail check");
    let strict = run(&["check", "--json", "--strict"], &[&mods]);
    assert!(!strict.status.success());

    let mc = run(&["mesh", "check", "--json"], &[&mods]);
    let v: Value = serde_json::from_slice(&mc.stdout).unwrap();
    assert!(v["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "FX-E233"));
}

#[test]
fn mesh_check_on_clean_file_and_mod() {
    let tmp = TempDir::new().unwrap();
    let mods = tmp.path().join("FableExtMods");
    write_mod(
        &mods,
        "body_a",
        "Media/Characters/Body.modelbin",
        &model_bundle(4, None),
    );
    let file = mods.join("body_a/assets/Media/Characters/Body.modelbin");

    let out = run(&["mesh", "check"], &[&file]);
    assert!(out.status.success(), "{}", stdout(&out));
    assert!(stdout(&out).contains("not decoded"));

    let out = run(&["mesh", "check", "--json"], &[&mods.join("body_a")]);
    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["diagnostics"].as_array().unwrap().len(), 0);

    let bad = tmp.path().join("bad.modelbin");
    fs::write(&bad, b"garbage").unwrap();
    assert!(!run(&["mesh", "check"], &[&bad]).status.success());
}
