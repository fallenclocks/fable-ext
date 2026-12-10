//! Engine-neutral decoded mesh model.
//!
//! Version-specific `.modelbin` decoders fill a [`MeshModel`]; `fablex mesh info` summarizes
//! it and the lint rules in [`mod@crate::mesh::lint`] read it. Nothing here knows about a game
//! version, so rules can be tested on hand-built synthetic meshes before any decoder exists.
//!
//! Space: the model uses glTF conventions (right-handed, +Y up, +Z forward, metres). Layout
//! writers in [`mod@crate::mesh::layout`] convert to and from the game's space.
//!
//! Vertex data stays in memory only. None of these types implement `Serialize`: reports are
//! built from counts and names, never by dumping buffers.

use serde::{Deserialize, Serialize};

/// Everything a decoder could read from one model bundle.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MeshModel {
    /// Mesh parts (one per draw call / material section), across all LODs.
    pub meshes: Vec<MeshPart>,
    /// Skeleton, when the bundle carries one.
    pub skeleton: Option<Skeleton>,
    /// Materials referenced by [`MeshPart::material`].
    pub materials: Vec<MaterialBinding>,
    /// Morph target (blend shape) names.
    pub morph_targets: Vec<String>,
}

/// Bone hierarchy.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Skeleton {
    /// Bones in index order; skin influences index into this list.
    pub bones: Vec<Bone>,
}

impl Skeleton {
    /// Bone names in index order.
    #[must_use]
    pub fn names(&self) -> Vec<&str> {
        self.bones.iter().map(|b| b.name.as_str()).collect()
    }
}

/// One bone.
#[derive(Debug, Clone, PartialEq)]
pub struct Bone {
    /// Bone name. Extra bones a mod declares are named `<mod_id>:<bone>`.
    pub name: String,
    /// Parent bone index, `None` for a root.
    pub parent: Option<u16>,
    /// Rest (bind) pose relative to the parent bone, or to the model for a root.
    pub rest: Transform,
}

impl Bone {
    /// A bone with an identity rest pose.
    #[must_use]
    pub fn new(name: impl Into<String>, parent: Option<u16>) -> Self {
        Self {
            name: name.into(),
            parent,
            rest: Transform::IDENTITY,
        }
    }
}

/// Translation, rotation (unit quaternion `x, y, z, w`) and scale, applied scale first.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Transform {
    /// Translation.
    pub translation: [f32; 3],
    /// Rotation as a unit quaternion `[x, y, z, w]`.
    pub rotation: [f32; 4],
    /// Scale.
    pub scale: [f32; 3],
}

impl Transform {
    /// No translation, no rotation, unit scale.
    pub const IDENTITY: Self = Self {
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
    };
}

impl Default for Transform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// Per-vertex offsets of one morph target (blend shape) on one mesh part.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MorphDelta {
    /// Morph target name (one of [`MeshModel::morph_targets`]).
    pub name: String,
    /// Position offset per vertex.
    pub positions: Vec<[f32; 3]>,
    /// Normal offset per vertex (empty when not stored).
    pub normals: Vec<[f32; 3]>,
}

/// A material a mesh part is bound to.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MaterialBinding {
    /// Material name or path.
    pub name: String,
    /// Vertex layout the material's shader expects, when known (from a decoded material).
    pub expected_layout: Option<VertexLayout>,
}

/// What a vertex element carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Semantic {
    /// Vertex position.
    Position,
    /// Vertex normal.
    Normal,
    /// Tangent (with or without handedness).
    Tangent,
    /// Bitangent / binormal.
    Bitangent,
    /// Vertex color.
    Color,
    /// Texture coordinate set.
    TexCoord,
    /// Skinning bone indices.
    BlendIndices,
    /// Skinning bone weights.
    BlendWeights,
    /// Anything else.
    Other,
}

/// One element of a vertex layout.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct VertexElement {
    /// What the element carries.
    pub semantic: Semantic,
    /// Semantic index (UV set 0, 1, ...).
    pub index: u8,
    /// Storage format name (DXGI-style, such as `R16G16_FLOAT`).
    pub format: String,
}

/// Ordered list of vertex elements.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VertexLayout {
    /// Elements in stream order.
    pub elements: Vec<VertexElement>,
}

impl VertexLayout {
    /// Builds a layout from `(semantic, index, format)` triples.
    #[must_use]
    pub fn from_triples(items: &[(Semantic, u8, &str)]) -> Self {
        Self {
            elements: items
                .iter()
                .map(|&(semantic, index, format)| VertexElement {
                    semantic,
                    index,
                    format: format.to_owned(),
                })
                .collect(),
        }
    }

    /// `true` when the layout has an element with this semantic.
    #[must_use]
    pub fn has(&self, semantic: Semantic) -> bool {
        self.elements.iter().any(|e| e.semantic == semantic)
    }

    /// Compact text form, such as `position0:R32G32B32_FLOAT, tex_coord0:R16G16_FLOAT`.
    #[must_use]
    pub fn describe(&self) -> String {
        self.elements
            .iter()
            .map(|e| {
                let sem = serde_json::to_value(e.semantic)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default();
                format!("{sem}{}:{}", e.index, e.format)
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// One bone influence on a vertex.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Influence {
    /// Index into [`Skeleton::bones`].
    pub bone: u16,
    /// Weight, normally in `0..=1`.
    pub weight: f32,
}

/// Axis-aligned bounding box.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Aabb {
    /// Minimum corner.
    pub min: [f32; 3],
    /// Maximum corner.
    pub max: [f32; 3],
}

/// One mesh part: a vertex and index buffer drawn with one material at one or more LODs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MeshPart {
    /// Mesh name.
    pub name: String,
    /// LODs this part is drawn at: bit `n` set means LOD `n`.
    pub lod_mask: u8,
    /// Index into [`MeshModel::materials`].
    pub material: usize,
    /// Vertex layout as stored.
    pub layout: VertexLayout,
    /// Positions, one per vertex.
    pub positions: Vec<[f32; 3]>,
    /// Normals (empty when absent).
    pub normals: Vec<[f32; 3]>,
    /// Tangents with handedness in `w` (empty when absent).
    pub tangents: Vec<[f32; 4]>,
    /// UV sets, each one per vertex.
    pub uv_sets: Vec<Vec<[f32; 2]>>,
    /// Triangle list indices.
    pub indices: Vec<u32>,
    /// Bone influences per vertex; `None` for a rigid mesh.
    pub skin: Option<Vec<Vec<Influence>>>,
    /// Most influences per vertex the stored format allows, when the decoder knows it.
    pub max_influences: Option<u8>,
    /// Declared bounding box, when stored.
    pub bounds: Option<Aabb>,
    /// Morph target offsets for this part (empty when it has none).
    pub morphs: Vec<MorphDelta>,
}

impl MeshPart {
    /// Number of vertices.
    #[must_use]
    pub fn vertex_count(&self) -> usize {
        self.positions.len()
    }

    /// Number of whole triangles in the index list.
    #[must_use]
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// LOD numbers in the mask, ascending.
    #[must_use]
    pub fn lods(&self) -> Vec<u8> {
        (0..8).filter(|b| self.lod_mask & (1 << b) != 0).collect()
    }

    /// Most bone influences with a non-zero weight on any one vertex.
    #[must_use]
    pub fn max_influences_used(&self) -> usize {
        self.skin
            .as_ref()
            .map(|s| {
                s.iter()
                    .map(|v| v.iter().filter(|i| i.weight != 0.0).count())
                    .max()
                    .unwrap_or(0)
            })
            .unwrap_or(0)
    }
}

/// Reference data for one body family, generated on the author's machine (mapping run).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReferenceBody {
    /// Body family id, such as `female_base`.
    pub family: String,
    /// Bones every mesh of this family must be able to skin to.
    pub bones: Vec<String>,
    /// Seam vertex positions that must be matched so parts join without gaps.
    pub seam_vertices: Vec<[f32; 3]>,
    /// Distance within which a seam vertex counts as matched.
    pub seam_tolerance: f32,
}
