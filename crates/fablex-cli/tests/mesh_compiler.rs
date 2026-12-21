//! The mesh compiler: glTF in, `.modelbin` out (synthetic test layout), glTF back, extra bones.
//! Every input is built in code or by `fablex mesh sample`; no game files.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use fablex_cli::mesh::compare::compare_models;
use fablex_cli::mesh::decode::{decode, DecodeOutcome};
use fablex_cli::mesh::extra_bones::ExtraBonesFile;
use fablex_cli::mesh::gltf_in;
use fablex_cli::mesh::gltf_out::{self, ExportOptions};
use fablex_cli::mesh::layout::synthetic::{self, SyntheticV1};
use fablex_cli::mesh::layout::ModelbinLayout;
use fablex_cli::mesh::model::{Bone, Influence, MeshModel, Transform};
use fablex_cli::mesh::sample;
use fablex_cli::mesh::sidecar::MeshSidecar;
use fablex_cli::schemas::{SchemaKind, SchemaSuite};
use forzatech_formats::{Endianness, GrubBundle, GrubBundleBuilder};
use serde_json::{json, Value};
use tempfile::TempDir;

const MOD_ID: &str = "testmod";
const TARGET: &str = "characters/test/body.modelbin";

fn fablex() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fablex"))
}

fn run(args: &[&str]) -> Output {
    Command::new(fablex())
        .args(args)
        .output()
        .expect("run fablex")
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn out_text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// The sample character with an extra `tail` bone under the pelvis, weighted on a few vertices.
fn model_with_tail() -> MeshModel {
    let mut m = sample::model();
    let sk = m.skeleton.as_mut().unwrap();
    let pelvis = u16::try_from(sk.bones.iter().position(|b| b.name == "pelvis").unwrap()).unwrap();
    sk.bones.push(Bone {
        name: "tail".into(),
        parent: Some(pelvis),
        rest: Transform {
            translation: [0.0, 0.0, -0.12],
            ..Transform::IDENTITY
        },
    });
    let tail = u16::try_from(sk.bones.len() - 1).unwrap();
    for part in &mut m.meshes {
        let skin = part.skin.as_mut().unwrap();
        for v in skin.iter_mut().take(3) {
            *v = vec![
                Influence {
                    bone: pelvis,
                    weight: 0.5,
                },
                Influence {
                    bone: tail,
                    weight: 0.5,
                },
            ];
        }
    }
    m
}

struct Setup {
    _tmp: TempDir,
    dir: PathBuf,
    mod_dir: PathBuf,
    skeleton: PathBuf,
}

/// sample -> skeleton glTF, a mod folder, and `model` written as `body.glb` + sidecar.
fn setup(model: &MeshModel) -> Setup {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().to_path_buf();
    let o = run(&["mesh", "sample", s(&dir.join("sample"))]);
    assert!(o.status.success(), "{}", out_text(&o));
    let skeleton = dir.join("skeleton.glb");
    let o = run(&[
        "mesh",
        "export",
        s(&dir.join("sample/sample_body.modelbin")),
        "--skeleton-only",
        "-o",
        s(&skeleton),
    ]);
    assert!(o.status.success(), "{}", out_text(&o));
    let mod_dir = dir.join("mods").join(MOD_ID);
    fs::create_dir_all(&mod_dir).unwrap();
    fs::write(
        mod_dir.join("manifest.json"),
        json!({"schema_version": 1, "mod_id": MOD_ID, "name": "t", "version": "1.0.0", "abi_version": "0.3"})
            .to_string(),
    )
    .unwrap();
    fs::write(
        dir.join("body.glb"),
        gltf_out::to_glb(model, ExportOptions::default()).unwrap(),
    )
    .unwrap();
    let sidecar = MeshSidecar {
        schema: 1,
        target: Some(TARGET.into()),
        family: Some(sample::FAMILY.into()),
        skeleton: Some("skeleton.glb".into()),
        reference: Some("sample/sample_body.reference.json".into()),
        ..MeshSidecar::default()
    };
    fs::write(
        dir.join("body.fablex.json"),
        serde_json::to_string_pretty(&sidecar).unwrap(),
    )
    .unwrap();
    Setup {
        _tmp: tmp,
        dir,
        mod_dir,
        skeleton,
    }
}

#[test]
fn gltf_round_trip_keeps_every_value() {
    let model = sample::model();
    let opts = ExportOptions::default();
    let glb = gltf_out::to_glb(&model, opts).unwrap();
    let back = gltf_in::read_bytes(&glb, None).unwrap();
    assert!(back.issues.is_empty(), "{:?}", back.issues);
    let diffs = compare_models(&model, &back.model, 1.0e-6);
    assert!(diffs.is_empty(), "{diffs:#?}");

    let text = gltf_out::to_gltf_embedded(&model, opts).unwrap();
    let back = gltf_in::read_bytes(text.as_bytes(), None).unwrap();
    assert!(compare_models(&model, &back.model, 1.0e-6).is_empty());
}

#[test]
fn synthetic_layout_round_trips_and_is_deterministic() {
    let model = model_with_tail();
    let a = SyntheticV1.write(&model).unwrap();
    let b = SyntheticV1.write(&model).unwrap();
    assert_eq!(a, b);
    let bundle = GrubBundle::parse(&a).unwrap();
    assert!(synthetic::is_synthetic(&bundle));
    let DecodeOutcome::Decoded(back) = decode(&bundle) else {
        panic!("not decoded")
    };
    assert_eq!(back, model);
}

#[test]
fn synthetic_decoder_never_panics_on_truncated_or_corrupt_payloads() {
    let payload = synthetic::encode(&sample::model()).unwrap();
    for cut in (0..payload.len()).step_by(7) {
        assert!(synthetic::decode_payload(&payload[..cut]).is_err());
    }
    let mut bad = payload.clone();
    for i in (12..bad.len()).step_by(97) {
        bad[i] ^= 0xFF;
        let _ = synthetic::decode_payload(&bad);
    }
}

#[test]
fn skeleton_only_export_has_bones_and_no_meshes() {
    let glb = gltf_out::to_glb(
        &sample::model(),
        ExportOptions {
            skeleton_only: true,
        },
    )
    .unwrap();
    let back = gltf_in::read_bytes(&glb, None).unwrap().model;
    assert!(back.meshes.is_empty());
    let names = back.skeleton.unwrap().names().join(",");
    assert!(names.starts_with("root,pelvis,spine_01"), "{names}");
}

#[test]
fn build_declares_extra_bones_and_reads_back() {
    let st = setup(&model_with_tail());
    let gltf = st.dir.join("body.glb");
    let o = run(&[
        "mesh",
        "build",
        s(&gltf),
        "--mod",
        s(&st.mod_dir),
        "--layout",
        "synthetic-v1",
        "--json",
    ]);
    assert!(o.status.success(), "{}", out_text(&o));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["check"]["ok"], true);
    assert_eq!(v["build"]["extra_bones"], json!(["testmod:tail"]));
    assert_eq!(v["build"]["loads_in_game"], false);

    // The declarations file: valid against its schema, parent is the skeleton's bone.
    let text = fs::read_to_string(st.mod_dir.join("character/extra_bones.json")).unwrap();
    let file: Value = serde_json::from_str(&text).unwrap();
    let suite = SchemaSuite::compile().unwrap();
    assert!(suite.validate(SchemaKind::ExtraBones, &file).is_empty());
    let parsed: ExtraBonesFile = serde_json::from_str(&text).unwrap();
    assert_eq!(parsed.bones[0].parent, "pelvis");
    assert_eq!(parsed.bones[0].used_by, vec![format!("assets/{TARGET}")]);

    // The built file decodes with the bone renamed to its declared id.
    let built = fs::read(st.mod_dir.join("assets").join(TARGET)).unwrap();
    let DecodeOutcome::Decoded(m) = decode(&GrubBundle::parse(&built).unwrap()) else {
        panic!("not decoded")
    };
    assert!(m.skeleton.unwrap().names().contains(&"testmod:tail"));

    // fablex check on the mod: the test layout is flagged, the extra bone is fine.
    let o = run(&["mesh", "check", s(&st.mod_dir), "--json"]);
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    let codes: Vec<&str> = v["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["code"].as_str().unwrap())
        .collect();
    assert_eq!(codes, vec!["FX-E236"]);

    // Building again changes nothing.
    let o = run(&[
        "mesh",
        "build",
        s(&gltf),
        "--mod",
        s(&st.mod_dir),
        "--layout",
        "synthetic-v1",
    ]);
    assert!(o.status.success(), "{}", out_text(&o));
    assert_eq!(
        fs::read_to_string(st.mod_dir.join("character/extra_bones.json")).unwrap(),
        text
    );
}

#[test]
fn undeclarable_extra_bone_blocks_the_build() {
    let mut model = model_with_tail();
    let sk = model.skeleton.as_mut().unwrap();
    sk.bones.push(Bone::new("floating", None));
    let floating = u16::try_from(sk.bones.len() - 1).unwrap();
    model.meshes[0].skin.as_mut().unwrap()[10] = vec![Influence {
        bone: floating,
        weight: 1.0,
    }];
    let st = setup(&model);
    let o = run(&[
        "mesh",
        "build",
        s(&st.dir.join("body.glb")),
        "--mod",
        s(&st.mod_dir),
        "--layout",
        "synthetic-v1",
        "--json",
    ]);
    assert_eq!(o.status.code(), Some(1), "{}", out_text(&o));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(v["build"].is_null());
    let d = &v["check"]["diagnostics"][0];
    assert_eq!(d["code"], "FX-E234");
    assert!(d["location"].as_str().unwrap().ends_with("#floating"));
    assert!(!st.mod_dir.join("assets").exists());
}

#[test]
fn check_without_skeleton_notes_it_and_still_lints() {
    let st = setup(&sample::model());
    fs::remove_file(st.dir.join("body.fablex.json")).unwrap();
    let o = run(&["mesh", "check", s(&st.dir.join("body.glb"))]);
    let text = out_text(&o);
    assert!(o.status.success(), "{text}");
    assert!(text.contains("No target skeleton"), "{text}");
    // With the skeleton given explicitly the check is quiet.
    let o = run(&[
        "mesh",
        "check",
        s(&st.dir.join("body.glb")),
        "--skeleton",
        s(&st.skeleton),
    ]);
    assert!(!out_text(&o).contains("No target skeleton"));
}

#[test]
fn build_without_a_game_layout_says_so() {
    let st = setup(&sample::model());
    let o = run(&[
        "mesh",
        "build",
        s(&st.dir.join("body.glb")),
        "-o",
        "x.modelbin",
    ]);
    assert!(!o.status.success());
    assert!(out_text(&o).contains("no game layout is known yet"));
}

#[test]
fn export_of_an_undecodable_bundle_points_to_the_survey() {
    let tmp = TempDir::new().unwrap();
    let mut b = GrubBundleBuilder::new_v1_1(Endianness::Little);
    b.add_blob(*b"Modl", 1, 4, vec![0; 16], &[]);
    let f = tmp.path().join("m.modelbin");
    fs::write(&f, b.build().unwrap()).unwrap();
    let o = run(&["mesh", "export", s(&f), "-o", s(&tmp.path().join("m.glb"))]);
    assert!(!o.status.success());
    assert!(out_text(&o).contains("fablex mesh survey"));
}

#[test]
fn sidecar_schema_matches_the_struct() {
    let full = MeshSidecar {
        schema_uri: Some("./.fablex/schemas/mesh_sidecar.schema.json".into()),
        schema: 1,
        target: Some(TARGET.into()),
        family: Some("mod:body".into()),
        fits: vec!["other:body".into()],
        slot: Some("mod:tail".into()),
        materials: [("Skin".to_owned(), "a/b.materialbin".to_owned())].into(),
        morphs: [("Belly".to_owned(), "mod:belly".to_owned())].into(),
        skeleton: Some("s.glb".into()),
        reference: Some("r.json".into()),
        max_influences: Some(4),
    };
    let v = serde_json::to_value(&full).unwrap();
    let suite = SchemaSuite::compile().unwrap();
    assert!(suite.validate(SchemaKind::MeshSidecar, &v).is_empty());
    let mut typo = v.clone();
    typo["familly"] = json!("x");
    assert!(!suite.validate(SchemaKind::MeshSidecar, &typo).is_empty());
    assert!(serde_json::from_value::<MeshSidecar>(typo).is_err());
    let mut escape = v;
    escape["target"] = json!("../outside.modelbin");
    assert!(!suite.validate(SchemaKind::MeshSidecar, &escape).is_empty());
}

/// A minimal glTF document with one triangle and the given extras.
fn tiny_gltf(node_name: &str, mode: u32, skin: bool) -> Vec<u8> {
    let mut bin: Vec<u8> = Vec::new();
    for p in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
        for x in p {
            bin.extend_from_slice(&x.to_le_bytes());
        }
    }
    // JOINTS_0 (u16 x4) all pointing at joint 1 (`neutral_bone`), WEIGHTS_0 = 1.
    for _ in 0..3 {
        for j in [1u16, 0, 0, 0] {
            bin.extend_from_slice(&j.to_le_bytes());
        }
    }
    for _ in 0..3 {
        for w in [1.0f32, 0.0, 0.0, 0.0] {
            bin.extend_from_slice(&w.to_le_bytes());
        }
    }
    let mut attrs = json!({ "POSITION": 0 });
    if skin {
        attrs["JOINTS_0"] = json!(1);
        attrs["WEIGHTS_0"] = json!(2);
    }
    let mut node = json!({ "name": node_name, "mesh": 0 });
    if skin {
        node["skin"] = json!(0);
    }
    let doc = json!({
        "asset": { "version": "2.0" },
        "scene": 0,
        "scenes": [{ "nodes": [0, 1, 2] }],
        "nodes": [node, { "name": "root" }, { "name": "neutral_bone" }],
        "skins": [{ "joints": [1, 2] }],
        "meshes": [{ "primitives": [{ "attributes": attrs, "mode": mode }] }],
        "buffers": [{ "byteLength": bin.len(), "uri": format!("data:application/octet-stream;base64,{}", b64(&bin)) }],
        "bufferViews": [
            { "buffer": 0, "byteOffset": 0, "byteLength": 36 },
            { "buffer": 0, "byteOffset": 36, "byteLength": 24 },
            { "buffer": 0, "byteOffset": 60, "byteLength": 48 }
        ],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 0] },
            { "bufferView": 1, "componentType": 5123, "count": 3, "type": "VEC4" },
            { "bufferView": 2, "componentType": 5126, "count": 3, "type": "VEC4" }
        ]
    });
    serde_json::to_vec(&doc).unwrap()
}

fn b64(data: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn check_codes(bytes: &[u8], name: &str) -> Vec<(String, String)> {
    let tmp = TempDir::new().unwrap();
    let f = tmp.path().join(name);
    fs::write(&f, bytes).unwrap();
    let o = run(&["mesh", "check", s(&f), "--json"]);
    let v: Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|_| panic!("{}", out_text(&o)));
    v["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            (
                d["code"].as_str().unwrap().to_owned(),
                d["location"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

#[test]
fn blender_neutral_bone_means_no_influence() {
    let codes = check_codes(&tiny_gltf("Shirt", 4, true), "a.gltf");
    assert!(
        codes
            .iter()
            .any(|(c, l)| c == "FX-E221" && l.ends_with("#Shirt")),
        "{codes:?}"
    );
    let import = gltf_in::read_bytes(&tiny_gltf("Shirt", 4, true), None).unwrap();
    assert_eq!(import.model.skeleton.unwrap().names(), vec!["root"]);
}

#[test]
fn convention_breaks_are_fx_e235() {
    let codes = check_codes(&tiny_gltf("Shirt_LOD9", 4, false), "a.gltf");
    assert!(
        codes
            .iter()
            .any(|(c, l)| c == "FX-E235" && l.ends_with("#Shirt_LOD9")),
        "{codes:?}"
    );
    let codes = check_codes(&tiny_gltf("Shirt", 1, false), "b.gltf");
    assert!(codes.iter().any(|(c, _)| c == "FX-E235"), "{codes:?}");
}

#[test]
fn external_buffers_must_sit_next_to_the_gltf() {
    let tmp = TempDir::new().unwrap();
    let glb = gltf_out::to_gltf_embedded(&sample::model(), ExportOptions::default()).unwrap();
    let mut doc: Value = serde_json::from_str(&glb).unwrap();
    let uri = doc["buffers"][0]["uri"].as_str().unwrap().to_owned();
    let data = {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(uri.split_once(";base64,").unwrap().1)
            .unwrap()
    };
    fs::write(tmp.path().join("body data.bin"), &data).unwrap();
    doc["buffers"][0]["uri"] = json!("body%20data.bin");
    let f = tmp.path().join("body.gltf");
    fs::write(&f, doc.to_string()).unwrap();
    let back = gltf_in::read_path(&f).unwrap();
    assert_eq!(back.model.meshes.len(), 2);

    doc["buffers"][0]["uri"] = json!("../elsewhere.bin");
    fs::write(&f, doc.to_string()).unwrap();
    assert!(gltf_in::read_path(&f)
        .unwrap_err()
        .contains("next to the glTF"));
}

#[test]
fn layouts_lists_the_test_layout() {
    let o = run(&["mesh", "layouts", "--json"]);
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v[0]["id"], "synthetic-v1");
    assert_eq!(v[0]["loads_in_game"], false);
}
