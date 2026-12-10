//! Every mesh lint rule (FX-E220..FX-E233) has a passing and a failing synthetic fixture.
//! All meshes here are built in code; no game files are involved.

#![forbid(unsafe_code)]

use fablex_cli::mesh::lint::{case_only_path_collisions, lint, rules, LintContext, ShippedPath};
use fablex_cli::mesh::model::{
    Aabb, Bone, Influence, MaterialBinding, MeshModel, MeshPart, ReferenceBody, Semantic, Skeleton,
    VertexLayout,
};
use fablex_scene::{ErrorCode, Severity};

fn layout() -> VertexLayout {
    VertexLayout::from_triples(&[
        (Semantic::Position, 0, "R32G32B32_FLOAT"),
        (Semantic::Normal, 0, "R16G16B16A16_SNORM"),
        (Semantic::Tangent, 0, "R16G16B16A16_SNORM"),
        (Semantic::TexCoord, 0, "R16G16_FLOAT"),
        (Semantic::BlendIndices, 0, "R8G8B8A8_UINT"),
        (Semantic::BlendWeights, 0, "R8G8B8A8_UNORM"),
    ])
}

fn skin_one(bone: u16) -> Vec<Influence> {
    vec![Influence { bone, weight: 1.0 }]
}

/// A clean skinned quad at LOD 0 and LOD 1 with a three-bone skeleton.
fn clean_model() -> MeshModel {
    let positions = vec![
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
    ];
    let part = |name: &str, lod_mask: u8| MeshPart {
        name: name.to_owned(),
        lod_mask,
        material: 0,
        layout: layout(),
        positions: positions.clone(),
        normals: vec![[0.0, 0.0, 1.0]; 4],
        tangents: vec![[1.0, 0.0, 0.0, 1.0]; 4],
        uv_sets: vec![vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]],
        indices: vec![0, 1, 2, 0, 2, 3],
        skin: Some(vec![skin_one(0), skin_one(1), skin_one(2), skin_one(1)]),
        max_influences: Some(4),
        bounds: Some(Aabb {
            min: [0.0, 0.0, 0.0],
            max: [1.0, 1.0, 0.0],
        }),
    };
    MeshModel {
        meshes: vec![part("body_lod0", 0b01), part("body_lod1", 0b10)],
        skeleton: Some(Skeleton {
            bones: vec![
                Bone {
                    name: "root".into(),
                    parent: None,
                },
                Bone {
                    name: "spine".into(),
                    parent: Some(0),
                },
                Bone {
                    name: "head".into(),
                    parent: Some(1),
                },
            ],
        }),
        materials: vec![MaterialBinding {
            name: "skin".into(),
            expected_layout: Some(layout()),
        }],
        morph_targets: vec![],
    }
}

fn codes(model: &MeshModel, ctx: &LintContext<'_>) -> Vec<(ErrorCode, Severity)> {
    lint(model, ctx)
        .into_iter()
        .map(|d| (d.code, d.severity))
        .collect()
}

fn ctx() -> LintContext<'static> {
    LintContext::new("body_mod", "assets/Media/body.modelbin")
}

fn assert_only(model: &MeshModel, ctx: &LintContext<'_>, code: ErrorCode, severity: Severity) {
    let got = codes(model, ctx);
    assert!(
        !got.is_empty() && got.iter().all(|&(c, s)| c == code && s == severity),
        "expected only {code} ({severity}), got {got:?}"
    );
}

#[test]
fn clean_model_passes_every_rule() {
    let model = clean_model();
    let diags = lint(&model, &ctx());
    assert!(diags.is_empty(), "clean model flagged: {diags:#?}");
}

#[test]
fn every_rule_has_a_distinct_mesh_code() {
    let mut seen: Vec<ErrorCode> = rules().iter().map(|r| r.code()).collect();
    seen.push(ErrorCode::FxE233);
    let n = seen.len();
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), n, "two rules share a code");
    for c in &seen {
        let num: u32 = c.as_str()[4..].parse().expect("numeric code");
        assert!((220..=233).contains(&num), "{c} outside the mesh range");
    }
}

#[test]
fn fx_e220_bone_missing_from_skeleton_or_target() {
    let mut m = clean_model();
    m.meshes[0].skin.as_mut().unwrap()[3] = skin_one(7);
    assert_only(&m, &ctx(), ErrorCode::FxE220, Severity::Error);

    let m = clean_model();
    let target = vec!["root".to_owned(), "spine".to_owned()];
    let mut c = ctx();
    c.target_skeleton = Some(&target);
    let diags = lint(&m, &c);
    assert!(diags
        .iter()
        .any(|d| d.code == ErrorCode::FxE220 && d.why.contains("head")));

    let full = vec!["root".to_owned(), "spine".to_owned(), "head".to_owned()];
    c.target_skeleton = Some(&full);
    assert!(lint(&m, &c).is_empty());
}

#[test]
fn fx_e221_vertex_without_influence() {
    let mut m = clean_model();
    m.meshes[0].skin.as_mut().unwrap()[3] = vec![Influence {
        bone: 1,
        weight: 0.0,
    }];
    assert_only(&m, &ctx(), ErrorCode::FxE221, Severity::Error);
}

#[test]
fn fx_e222_too_many_influences() {
    let mut m = clean_model();
    m.meshes[0].skin.as_mut().unwrap()[0] = (0..5)
        .map(|i| Influence {
            bone: i % 3,
            weight: 0.2,
        })
        .collect();
    assert_only(&m, &ctx(), ErrorCode::FxE222, Severity::Error);

    // Without a decoder-provided limit the default (8) applies, so 5 is fine.
    m.meshes[0].max_influences = None;
    m.meshes[1].max_influences = None;
    assert!(lint(&m, &ctx()).is_empty());
}

#[test]
fn fx_e223_weights_not_normalized() {
    let mut m = clean_model();
    m.meshes[0].skin.as_mut().unwrap()[0] = vec![
        Influence {
            bone: 0,
            weight: 0.5,
        },
        Influence {
            bone: 1,
            weight: 0.3,
        },
    ];
    assert_only(&m, &ctx(), ErrorCode::FxE223, Severity::Warning);
}

#[test]
fn fx_e224_missing_lod0_or_gap() {
    let mut m = clean_model();
    m.meshes[0].lod_mask = 0b100; // LODs 1 and 2: no LOD 0
    assert_only(&m, &ctx(), ErrorCode::FxE224, Severity::Error);

    let mut m = clean_model();
    m.meshes[1].lod_mask = 0b100; // LODs 0 and 2: gap at 1
    assert_only(&m, &ctx(), ErrorCode::FxE224, Severity::Warning);
}

#[test]
fn fx_e225_lods_disagree() {
    let mut m = clean_model();
    m.materials.push(MaterialBinding {
        name: "skin_lowres".into(),
        expected_layout: Some(layout()),
    });
    m.meshes[1].material = 1;
    assert_only(&m, &ctx(), ErrorCode::FxE225, Severity::Warning);

    // LOD 1 skinning to a bone LOD 0 never uses.
    let mut m = clean_model();
    m.meshes[0].skin = Some(vec![skin_one(0), skin_one(1), skin_one(1), skin_one(1)]);
    assert_only(&m, &ctx(), ErrorCode::FxE225, Severity::Warning);
}

#[test]
fn fx_e226_layout_does_not_match_material() {
    let mut m = clean_model();
    m.materials[0].expected_layout = Some(VertexLayout::from_triples(&[
        (Semantic::Position, 0, "R32G32B32_FLOAT"),
        (Semantic::TexCoord, 0, "R32G32_FLOAT"),
    ]));
    let got = codes(&m, &ctx());
    assert_eq!(got.len(), 2, "{got:?}"); // one per mesh part
    assert!(got
        .iter()
        .all(|&(c, s)| c == ErrorCode::FxE226 && s == Severity::Error));

    // Unknown expected layout: nothing to compare against.
    m.materials[0].expected_layout = None;
    assert!(lint(&m, &ctx()).is_empty());

    // Material index out of range is the same problem.
    let mut m = clean_model();
    m.meshes[1].material = 9;
    let got = codes(&m, &ctx());
    assert!(
        got.contains(&(ErrorCode::FxE226, Severity::Error)),
        "{got:?}"
    );
}

fn strip(layout: &VertexLayout, sem: Semantic) -> VertexLayout {
    VertexLayout {
        elements: layout
            .elements
            .iter()
            .filter(|e| e.semantic != sem)
            .cloned()
            .collect(),
    }
}

#[test]
fn fx_e227_missing_uv() {
    let mut m = clean_model();
    for part in &mut m.meshes {
        part.uv_sets.clear();
        part.layout = strip(&part.layout, Semantic::TexCoord);
    }
    m.materials[0].expected_layout = None;
    assert_only(&m, &ctx(), ErrorCode::FxE227, Severity::Warning);
}

#[test]
fn fx_e228_missing_tangents() {
    let mut m = clean_model();
    for part in &mut m.meshes {
        part.tangents.clear();
        part.layout = strip(&part.layout, Semantic::Tangent);
    }
    m.materials[0].expected_layout = None;
    assert_only(&m, &ctx(), ErrorCode::FxE228, Severity::Warning);
}

#[test]
fn fx_e229_body_family_mismatch() {
    let reference = ReferenceBody {
        family: "base_body".into(),
        bones: vec!["root".into(), "spine".into(), "head".into()],
        seam_vertices: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
        seam_tolerance: 1.0e-3,
    };
    let m = clean_model();
    let mut c = ctx();
    c.reference_body = Some(&reference);
    c.declared_family = Some("base_body");
    assert!(lint(&m, &c).is_empty(), "fits its family");

    c.declared_family = Some("other_body");
    assert_only(&m, &c, ErrorCode::FxE229, Severity::Error);

    c.declared_family = Some("base_body");
    let mut moved = clean_model();
    moved.meshes[0].positions[1] = [1.1, 0.0, 0.0];
    moved.meshes[0].bounds = Some(Aabb {
        min: [0.0, 0.0, 0.0],
        max: [1.1, 1.0, 0.0],
    });
    let diags = lint(&moved, &c);
    assert!(
        diags.len() == 1 && diags[0].code == ErrorCode::FxE229 && diags[0].why.contains("seam"),
        "{diags:#?}"
    );

    let fewer = clean_model();
    let mut reference2 = reference.clone();
    reference2.bones.push("neck".into());
    c.reference_body = Some(&reference2);
    assert_only(&fewer, &c, ErrorCode::FxE229, Severity::Error);
}

#[test]
fn fx_e230_degenerate_triangles() {
    let mut m = clean_model();
    m.meshes[0].indices.extend_from_slice(&[0, 0, 1]);
    assert_only(&m, &ctx(), ErrorCode::FxE230, Severity::Warning);

    let mut m = clean_model();
    m.meshes[0].positions[3] = [0.5, 0.5, 0.0]; // collinear with 0 and 2
    m.meshes[0].indices = vec![0, 1, 2, 0, 2, 3];
    assert_only(&m, &ctx(), ErrorCode::FxE230, Severity::Warning);
}

#[test]
fn fx_e231_bad_values() {
    let mut m = clean_model();
    m.meshes[0].normals[2] = [f32::NAN, 0.0, 1.0];
    assert_only(&m, &ctx(), ErrorCode::FxE231, Severity::Error);

    let mut m = clean_model();
    m.meshes[0].indices.extend_from_slice(&[0, 1, 9]);
    assert_only(&m, &ctx(), ErrorCode::FxE231, Severity::Error);

    let mut m = clean_model();
    m.meshes[0].uv_sets[0].pop();
    assert_only(&m, &ctx(), ErrorCode::FxE231, Severity::Error);
}

#[test]
fn fx_e232_bad_bounds() {
    let mut m = clean_model();
    m.meshes[0].bounds = Some(Aabb {
        min: [0.0, 0.0, 0.0],
        max: [0.5, 0.5, 0.0],
    });
    assert_only(&m, &ctx(), ErrorCode::FxE232, Severity::Error);

    let mut m = clean_model();
    m.meshes[0].bounds = Some(Aabb {
        min: [2.0, 0.0, 0.0],
        max: [1.0, 1.0, 0.0],
    });
    assert_only(&m, &ctx(), ErrorCode::FxE232, Severity::Error);
}

#[test]
fn fx_e233_paths_differing_only_by_case() {
    let p = |m: &str, v: &str| ShippedPath {
        mod_id: m.into(),
        vpath: v.into(),
        file: format!("{m}/assets/{v}"),
    };
    let clean = [
        p("a", "Media/Characters/Body.modelbin"),
        p("b", "Media/Characters/Head.modelbin"),
    ];
    assert!(case_only_path_collisions(&clean, &[]).is_empty());

    let clash = [
        p("a", "Media/Characters/Body.modelbin"),
        p("b", "media/characters/body.modelbin"),
    ];
    let d = case_only_path_collisions(&clash, &[]);
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].code, ErrorCode::FxE233);
    assert_eq!(d[0].severity, Severity::Warning);
    assert_eq!(d[0].mods, vec!["a", "b"]);

    let game = vec!["Media/Characters/Body.modelbin".to_owned()];
    let d = case_only_path_collisions(&[p("a", "Media/characters/Body.modelbin")], &game);
    assert_eq!(d.len(), 1);
    assert!(d[0].why.contains("Media/Characters/Body.modelbin"));
    assert!(case_only_path_collisions(&clean[..1], &game).is_empty());
}

#[test]
fn findings_name_mod_and_mesh() {
    let mut m = clean_model();
    m.meshes[0].skin.as_mut().unwrap()[0] = skin_one(7);
    let d = lint(&m, &ctx());
    assert_eq!(d[0].mods, vec!["body_mod"]);
    assert_eq!(
        d[0].location.as_deref(),
        Some("assets/Media/body.modelbin#body_lod0")
    );
}
