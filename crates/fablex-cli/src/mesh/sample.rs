//! `fablex mesh sample`: a made-up character to practise the pipeline on before the game is out.
//!
//! It writes a small humanoid skeleton with a simple skinned body in the synthetic test layout,
//! plus reference data for its body family. Authors (and the Blender add-on tests) can export its
//! skeleton, rig a mesh to it, check and build, with no game files at all.

use std::f32::consts::TAU;

use super::model::{
    Bone, Influence, MaterialBinding, MeshModel, MeshPart, MorphDelta, ReferenceBody, Semantic,
    Skeleton, Transform, VertexLayout,
};

/// Body family id of the sample, namespaced like `character/bodies.json` family ids.
pub const FAMILY: &str = "fablex_sample:body";

/// `(name, parent, translation relative to the parent)`, parents first. Metres, +Y up.
const BONES: &[(&str, Option<u16>, [f32; 3])] = &[
    ("root", None, [0.0, 0.0, 0.0]),
    ("pelvis", Some(0), [0.0, 1.0, 0.0]),
    ("spine_01", Some(1), [0.0, 0.12, 0.0]),
    ("spine_02", Some(2), [0.0, 0.18, 0.0]),
    ("neck", Some(3), [0.0, 0.25, 0.0]),
    ("head", Some(4), [0.0, 0.1, 0.0]),
    ("clavicle_l", Some(3), [0.05, 0.2, 0.0]),
    ("upperarm_l", Some(6), [0.15, 0.0, 0.0]),
    ("lowerarm_l", Some(7), [0.28, 0.0, 0.0]),
    ("hand_l", Some(8), [0.25, 0.0, 0.0]),
    ("clavicle_r", Some(3), [-0.05, 0.2, 0.0]),
    ("upperarm_r", Some(10), [-0.15, 0.0, 0.0]),
    ("lowerarm_r", Some(11), [-0.28, 0.0, 0.0]),
    ("hand_r", Some(12), [-0.25, 0.0, 0.0]),
    ("thigh_l", Some(1), [0.1, -0.05, 0.0]),
    ("calf_l", Some(14), [0.0, -0.45, 0.0]),
    ("foot_l", Some(15), [0.0, -0.42, 0.0]),
    ("thigh_r", Some(1), [-0.1, -0.05, 0.0]),
    ("calf_r", Some(17), [0.0, -0.45, 0.0]),
    ("foot_r", Some(18), [0.0, -0.42, 0.0]),
];

/// The sample skeleton.
#[must_use]
pub fn skeleton() -> Skeleton {
    Skeleton {
        bones: BONES
            .iter()
            .map(|&(name, parent, t)| Bone {
                name: name.to_owned(),
                parent,
                rest: Transform {
                    translation: t,
                    ..Transform::IDENTITY
                },
            })
            .collect(),
    }
}

/// A torso tube from the pelvis to the head: rings at the spine bones' heights, each ring
/// skinned to its bone and blended with the next.
fn torso(name: &str, lod: u8, segments: usize) -> MeshPart {
    // (height, radius, bone index)
    let rings: &[(f32, f32, u16)] = &[
        (1.0, 0.16, 1),
        (1.12, 0.15, 2),
        (1.3, 0.17, 3),
        (1.55, 0.07, 4),
        (1.65, 0.1, 5),
        (1.85, 0.08, 5),
    ];
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut tangents = Vec::new();
    let mut uvs = Vec::new();
    let mut skin = Vec::new();
    let mut belly = Vec::new();
    for (r, &(y, radius, bone)) in rings.iter().enumerate() {
        for s in 0..=segments {
            #[allow(clippy::cast_precision_loss)]
            let a = TAU * s as f32 / segments as f32;
            let (sin, cos) = a.sin_cos();
            positions.push([cos * radius, y, sin * radius]);
            normals.push([cos, 0.0, sin]);
            tangents.push([-sin, 0.0, cos, 1.0]);
            #[allow(clippy::cast_precision_loss)]
            uvs.push([
                s as f32 / segments as f32,
                r as f32 / (rings.len() - 1) as f32,
            ]);
            let next = rings.get(r + 1).map_or(bone, |n| n.2);
            skin.push(if next == bone {
                vec![Influence { bone, weight: 1.0 }]
            } else {
                vec![
                    Influence { bone, weight: 0.75 },
                    Influence {
                        bone: next,
                        weight: 0.25,
                    },
                ]
            });
            // A belly morph: rings 1 and 2 push forward (+Z).
            let push = if (1..=2).contains(&r) {
                sin.max(0.0) * 0.04
            } else {
                0.0
            };
            belly.push([0.0, 0.0, push]);
        }
    }
    let stride = u32::try_from(segments + 1).unwrap_or(u32::MAX);
    let mut indices = Vec::new();
    for r in 0..u32::try_from(rings.len() - 1).unwrap_or(0) {
        for s in 0..u32::try_from(segments).unwrap_or(0) {
            let a = r * stride + s;
            let b = a + stride;
            indices.extend_from_slice(&[a, b, a + 1, a + 1, b, b + 1]);
        }
    }
    let n = positions.len();
    MeshPart {
        name: name.to_owned(),
        lod_mask: 1 << lod,
        material: 0,
        layout: VertexLayout::from_triples(&[
            (Semantic::Position, 0, "R32G32B32_FLOAT"),
            (Semantic::Normal, 0, "R32G32B32_FLOAT"),
            (Semantic::Tangent, 0, "R32G32B32A32_FLOAT"),
            (Semantic::TexCoord, 0, "R32G32_FLOAT"),
            (Semantic::BlendIndices, 0, "R16G16B16A16_UINT"),
            (Semantic::BlendWeights, 0, "R32G32B32A32_FLOAT"),
        ]),
        bounds: super::compare::compute_bounds(&positions),
        positions,
        normals,
        tangents,
        uv_sets: vec![uvs],
        indices,
        skin: Some(skin),
        max_influences: Some(8),
        morphs: vec![MorphDelta {
            name: "fablex_sample:belly".to_owned(),
            positions: belly,
            normals: vec![[0.0; 3]; n],
        }],
    }
}

/// The sample character: skeleton, a torso at LOD 0 and LOD 1, one morph target.
#[must_use]
pub fn model() -> MeshModel {
    MeshModel {
        meshes: vec![
            torso("sample_body_LOD0", 0, 16),
            torso("sample_body_LOD1", 1, 8),
        ],
        skeleton: Some(skeleton()),
        materials: vec![MaterialBinding {
            name: "sample/skin.materialbin".to_owned(),
            expected_layout: None,
        }],
        morph_targets: vec!["fablex_sample:belly".to_owned()],
    }
}

/// Reference data for [`FAMILY`].
#[must_use]
pub fn reference() -> ReferenceBody {
    ReferenceBody {
        family: FAMILY.to_owned(),
        bones: BONES.iter().map(|b| b.0.to_owned()).collect(),
        seam_vertices: Vec::new(),
        seam_tolerance: 0.001,
    }
}
