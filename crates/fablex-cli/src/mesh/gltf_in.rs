//! glTF 2.0 reader: `.gltf` / `.glb` to [`MeshModel`], following the FableExt conventions
//! (`docs/.../architecture/gltf-conventions.md`).
//!
//! - One mesh part per glTF primitive, named after its node (the Blender object), so findings
//!   point at the object the author has to fix.
//! - A node named `<name>_LOD<n>` is drawn at LOD `n`; any other node is LOD 0.
//! - Bones come from the skins' joints, by node name, in first-seen order. Rest poses are the
//!   joint nodes' local transforms; a root joint's rest includes its parent nodes (the armature).
//! - Rigid (unskinned) meshes have their node's world transform baked in.
//! - Morph target names come from `mesh.extras.targetNames` (what Blender writes).
//!
//! Problems that stop a file from being read return `Err`; problems an author should fix come
//! back as [`Issue`]s and become `FX-E235` findings.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use base64::Engine as _;

use super::math::{self, Mat4};
use super::model::{
    Aabb, Bone, Influence, MaterialBinding, MeshModel, MeshPart, MorphDelta, Semantic, Skeleton,
    Transform, VertexLayout,
};

/// Highest LOD number a node name may carry (`_LOD7`).
pub const MAX_LOD: u8 = 7;

/// How serious an [`Issue`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueLevel {
    /// The mesh cannot be built as it is.
    Error,
    /// The mesh can be built but probably not as intended.
    Warning,
}

/// A convention problem found while reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    /// Severity.
    pub level: IssueLevel,
    /// Node (Blender object) it belongs to, when there is one.
    pub object: Option<String>,
    /// What is wrong.
    pub what: String,
    /// How to fix it.
    pub how: String,
}

/// Result of reading a glTF file.
#[derive(Debug, Clone, Default)]
pub struct GltfImport {
    /// The model, in glTF space.
    pub model: MeshModel,
    /// Convention problems.
    pub issues: Vec<Issue>,
}

/// Reads a `.gltf` (with embedded or neighbouring buffers) or `.glb` file.
///
/// # Errors
/// Returns a one-line reason when the file cannot be read or parsed as glTF 2.0.
pub fn read_path(path: &Path) -> Result<GltfImport, String> {
    let bytes = fs::read(path).map_err(|e| format!("failed to read '{}': {e}", path.display()))?;
    read_bytes(&bytes, path.parent())
        .map_err(|e| format!("'{}' could not be read as glTF: {e}", path.display()))
}

/// Reads glTF bytes. External buffer URIs resolve against `base_dir`.
///
/// # Errors
/// Returns a one-line reason when the data is not valid glTF 2.0 or a buffer is missing.
pub fn read_bytes(bytes: &[u8], base_dir: Option<&Path>) -> Result<GltfImport, String> {
    let gltf = gltf::Gltf::from_slice(bytes).map_err(|e| e.to_string())?;
    let buffers = load_buffers(&gltf, base_dir)?;
    Reader::new(&gltf.document, &buffers).read()
}

fn load_buffers(gltf: &gltf::Gltf, base_dir: Option<&Path>) -> Result<Vec<Vec<u8>>, String> {
    let mut out = Vec::new();
    for buffer in gltf.document.buffers() {
        let data = match buffer.source() {
            gltf::buffer::Source::Bin => gltf
                .blob
                .clone()
                .ok_or("the file refers to a binary chunk it does not have")?,
            gltf::buffer::Source::Uri(uri) => {
                if let Some(rest) = uri.strip_prefix("data:") {
                    let (_, b64) = rest
                        .split_once(";base64,")
                        .ok_or("only base64 data URIs are supported")?;
                    base64::engine::general_purpose::STANDARD
                        .decode(b64)
                        .map_err(|e| format!("bad base64 buffer: {e}"))?
                } else {
                    let decoded = percent_decode(uri);
                    if decoded.contains("..") || Path::new(&decoded).is_absolute() {
                        return Err(format!(
                            "buffer '{uri}' must be a file next to the glTF, not elsewhere"
                        ));
                    }
                    let path = base_dir.unwrap_or_else(|| Path::new(".")).join(&decoded);
                    fs::read(&path)
                        .map_err(|e| format!("failed to read buffer '{}': {e}", path.display()))?
                }
            }
        };
        if data.len() < buffer.length() {
            return Err(format!(
                "buffer {} has {} bytes, the file declares {}",
                buffer.index(),
                data.len(),
                buffer.length()
            ));
        }
        out.push(data);
    }
    Ok(out)
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Splits `Body_LOD2` into (`Body`, 2). Names without a suffix are LOD 0.
#[must_use]
pub fn split_lod(name: &str) -> (String, Option<u32>) {
    if let Some(pos) = name.rfind('_') {
        let suffix = &name[pos + 1..];
        if suffix.len() > 3 && suffix[..3].eq_ignore_ascii_case("lod") {
            if let Ok(n) = suffix[3..].parse::<u32>() {
                return (name[..pos].to_owned(), Some(n));
            }
        }
    }
    (name.to_owned(), None)
}

struct Reader<'a> {
    doc: &'a gltf::Document,
    buffers: &'a [Vec<u8>],
    parents: Vec<Option<usize>>,
    world: Vec<Mat4>,
    issues: Vec<Issue>,
}

fn node_label(node: &gltf::Node<'_>) -> String {
    node.name()
        .map_or_else(|| format!("node{}", node.index()), str::to_owned)
}

fn mat_from(cols: [[f32; 4]; 4]) -> Mat4 {
    let mut m = [0.0; 16];
    for (c, col) in cols.iter().enumerate() {
        m[c * 4..c * 4 + 4].copy_from_slice(col);
    }
    m
}

fn local_matrix(node: &gltf::Node<'_>) -> Mat4 {
    mat_from(node.transform().matrix())
}

impl<'a> Reader<'a> {
    fn new(doc: &'a gltf::Document, buffers: &'a [Vec<u8>]) -> Self {
        let n = doc.nodes().count();
        let mut parents = vec![None; n];
        for node in doc.nodes() {
            for child in node.children() {
                parents[child.index()] = Some(node.index());
            }
        }
        let mut world = vec![math::IDENTITY; n];
        let mut done = vec![false; n];
        for i in 0..n {
            Self::compute_world(doc, &parents, i, &mut world, &mut done, 0);
        }
        Self {
            doc,
            buffers,
            parents,
            world,
            issues: Vec::new(),
        }
    }

    fn compute_world(
        doc: &gltf::Document,
        parents: &[Option<usize>],
        i: usize,
        world: &mut [Mat4],
        done: &mut [bool],
        depth: usize,
    ) {
        if done[i] || depth > 512 {
            return;
        }
        let Some(node) = doc.nodes().nth(i) else {
            return;
        };
        let local = local_matrix(&node);
        world[i] = match parents[i] {
            Some(p) => {
                Self::compute_world(doc, parents, p, world, done, depth + 1);
                math::mul(&world[p], &local)
            }
            None => local,
        };
        done[i] = true;
    }

    fn issue(&mut self, level: IssueLevel, object: Option<String>, what: String, how: &str) {
        self.issues.push(Issue {
            level,
            object,
            what,
            how: how.to_owned(),
        });
    }

    /// Nodes of the default scene (or every scene), depth first.
    fn scene_nodes(&self) -> Vec<gltf::Node<'a>> {
        let roots: Vec<gltf::Node<'a>> = match self.doc.default_scene() {
            Some(scene) => scene.nodes().collect(),
            None => self.doc.scenes().flat_map(|s| s.nodes()).collect(),
        };
        let mut out = Vec::new();
        let mut stack: Vec<gltf::Node<'a>> = roots.into_iter().rev().collect();
        let mut seen = vec![false; self.doc.nodes().count()];
        while let Some(node) = stack.pop() {
            if std::mem::replace(&mut seen[node.index()], true) {
                continue;
            }
            let children: Vec<_> = node.children().collect();
            out.push(node);
            stack.extend(children.into_iter().rev());
        }
        out
    }

    fn read(mut self) -> Result<GltfImport, String> {
        let nodes = self.scene_nodes();

        // Skeleton: joints of every skin used in the scene, by node, first seen first.
        let mut joint_bone: BTreeMap<usize, u16> = BTreeMap::new();
        let mut joint_nodes: Vec<gltf::Node<'a>> = Vec::new();
        let mut skins: Vec<gltf::Skin<'a>> = Vec::new();
        for node in &nodes {
            if let Some(skin) = node.skin() {
                if !skins.iter().any(|s| s.index() == skin.index()) {
                    skins.push(skin);
                }
            }
        }
        // A skeleton-only file (from `fablex mesh export --skeleton-only`) has a skin no mesh
        // uses: read it too.
        if skins.is_empty() {
            skins.extend(self.doc.skins());
        }
        for skin in &skins {
            for joint in skin.joints() {
                if joint_bone.contains_key(&joint.index()) || is_neutral_bone(&joint) {
                    continue;
                }
                let idx = u16::try_from(joint_nodes.len())
                    .map_err(|_| "more than 65535 bones".to_owned())?;
                joint_bone.insert(joint.index(), idx);
                joint_nodes.push(joint);
            }
        }
        let skeleton = if joint_nodes.is_empty() {
            None
        } else {
            Some(self.build_skeleton(&joint_nodes, &joint_bone))
        };

        // Materials, by glTF material index (None = no material).
        let mut materials: Vec<MaterialBinding> = Vec::new();
        let mut material_index: BTreeMap<Option<usize>, usize> = BTreeMap::new();
        let mut morph_targets: Vec<String> = Vec::new();
        let mut meshes = Vec::new();

        for node in &nodes {
            let Some(mesh) = node.mesh() else { continue };
            let label = node_label(node);
            let (_, lod) = split_lod(&label);
            let lod = lod.unwrap_or(0);
            if lod > u32::from(MAX_LOD) {
                self.issue(
                    IssueLevel::Error,
                    Some(label.clone()),
                    format!("LOD {lod} is above the highest supported LOD ({MAX_LOD})"),
                    "Name LODs _LOD0 to _LOD7.",
                );
                continue;
            }
            let lod_mask = 1u8 << lod;
            let names = target_names(&mesh);
            let skin = node.skin();
            let bake = if skin.is_none() {
                let w = self.world[node.index()];
                (!math::is_identity(&w, 1.0e-6)).then_some(w)
            } else {
                None
            };
            for prim in mesh.primitives() {
                if prim.mode() != gltf::mesh::Mode::Triangles {
                    self.issue(
                        IssueLevel::Error,
                        Some(label.clone()),
                        format!("a primitive uses {:?} instead of triangles", prim.mode()),
                        "Export faces as triangles (Blender does this by default).",
                    );
                    continue;
                }
                let mat = prim.material();
                let key = mat.index();
                let material = *material_index.entry(key).or_insert_with(|| {
                    materials.push(MaterialBinding {
                        name: mat.name().map_or_else(
                            || key.map_or_else(String::new, |i| format!("material{i}")),
                            str::to_owned,
                        ),
                        expected_layout: None,
                    });
                    materials.len() - 1
                });
                if key.is_none() {
                    self.issue(
                        IssueLevel::Warning,
                        Some(label.clone()),
                        "a part has no material".to_owned(),
                        "Assign a material, and map its name to a game material in the sidecar.",
                    );
                }
                let mut part =
                    self.read_primitive(&prim, &label, &names, skin.as_ref(), &joint_bone)?;
                part.lod_mask = lod_mask;
                part.material = material;
                if let Some(m) = bake {
                    bake_transform(&mut part, &m);
                }
                for morph in &part.morphs {
                    if !morph_targets.contains(&morph.name) {
                        morph_targets.push(morph.name.clone());
                    }
                }
                meshes.push(part);
            }
        }

        if meshes.is_empty() && skeleton.is_none() {
            self.issue(
                IssueLevel::Error,
                None,
                "the file has no meshes and no skeleton".to_owned(),
                "Select the objects to export, or check the export settings.",
            );
        }

        Ok(GltfImport {
            model: MeshModel {
                meshes,
                skeleton,
                materials,
                morph_targets,
            },
            issues: self.issues,
        })
    }

    fn build_skeleton(
        &mut self,
        joint_nodes: &[gltf::Node<'a>],
        joint_bone: &BTreeMap<usize, u16>,
    ) -> Skeleton {
        let mut bones = Vec::with_capacity(joint_nodes.len());
        let mut armature_warned = false;
        for joint in joint_nodes {
            // Nearest ancestor that is also a joint.
            let mut p = self.parents[joint.index()];
            let mut parent = None;
            while let Some(pi) = p {
                if let Some(&b) = joint_bone.get(&pi) {
                    parent = Some(b);
                    break;
                }
                p = self.parents[pi];
            }
            let rest = match parent {
                Some(_) => {
                    let (translation, rotation, scale) = joint.transform().decomposed();
                    // A non-joint node between two joints is folded into the child.
                    let direct =
                        self.parents[joint.index()].is_some_and(|pi| joint_bone.contains_key(&pi));
                    if direct {
                        Transform {
                            translation,
                            rotation,
                            scale,
                        }
                    } else {
                        let parent_node = joint_nodes[usize::from(parent.unwrap_or(0))].index();
                        let inv = math::inverse_affine(&self.world[parent_node])
                            .unwrap_or(math::IDENTITY);
                        math::decompose(&math::mul(&inv, &self.world[joint.index()]))
                    }
                }
                None => {
                    if let Some(pi) = self.parents[joint.index()] {
                        if !armature_warned && !math::is_identity(&self.world[pi], 1.0e-5) {
                            armature_warned = true;
                            let name = self
                                .doc
                                .nodes()
                                .nth(pi)
                                .map(|n| node_label(&n))
                                .unwrap_or_default();
                            self.issue(
                                IssueLevel::Warning,
                                Some(name),
                                "the armature is moved, rotated or scaled".to_owned(),
                                "Apply all transforms to the armature (Object > Apply > All Transforms).",
                            );
                        }
                    }
                    math::decompose(&self.world[joint.index()])
                }
            };
            bones.push(Bone {
                name: node_label(joint),
                parent,
                rest,
            });
        }
        Skeleton { bones }
    }

    fn read_primitive(
        &mut self,
        prim: &gltf::Primitive<'a>,
        label: &str,
        names: &[String],
        skin: Option<&gltf::Skin<'a>>,
        joint_bone: &BTreeMap<usize, u16>,
    ) -> Result<MeshPart, String> {
        let buffers = self.buffers;
        let reader = prim.reader(|b| buffers.get(b.index()).map(Vec::as_slice));
        let positions: Vec<[f32; 3]> = reader
            .read_positions()
            .ok_or_else(|| format!("'{label}' has a primitive with no positions"))?
            .collect();
        let n = positions.len();
        let normals: Vec<[f32; 3]> = reader
            .read_normals()
            .map(Iterator::collect)
            .unwrap_or_default();
        let tangents: Vec<[f32; 4]> = reader
            .read_tangents()
            .map(Iterator::collect)
            .unwrap_or_default();
        let mut uv_sets = Vec::new();
        while let Some(uv) =
            reader.read_tex_coords(u32::try_from(uv_sets.len()).unwrap_or(u32::MAX))
        {
            uv_sets.push(uv.into_f32().collect::<Vec<_>>());
        }
        let indices: Vec<u32> = match reader.read_indices() {
            Some(i) => i.into_u32().collect(),
            None => (0..u32::try_from(n).map_err(|_| "too many vertices")?).collect(),
        };

        let mut layout = vec![(Semantic::Position, 0u8, "R32G32B32_FLOAT")];
        if !normals.is_empty() {
            layout.push((Semantic::Normal, 0, "R32G32B32_FLOAT"));
        }
        if !tangents.is_empty() {
            layout.push((Semantic::Tangent, 0, "R32G32B32A32_FLOAT"));
        }
        for i in 0..uv_sets.len() {
            layout.push((
                Semantic::TexCoord,
                u8::try_from(i).unwrap_or(u8::MAX),
                "R32G32_FLOAT",
            ));
        }

        let skin_data = match skin {
            Some(skin) => {
                let joints: Vec<usize> = skin.joints().map(|j| j.index()).collect();
                let neutral: Vec<usize> = skin
                    .joints()
                    .filter(is_neutral_bone)
                    .map(|j| j.index())
                    .collect();
                let mut per_vertex: Vec<Vec<Influence>> = vec![Vec::new(); n];
                let mut set = 0u32;
                while let (Some(js), Some(ws)) = (reader.read_joints(set), reader.read_weights(set))
                {
                    for (v, (j, w)) in js.into_u16().zip(ws.into_f32()).enumerate() {
                        let Some(slot) = per_vertex.get_mut(v) else {
                            break;
                        };
                        for k in 0..4 {
                            if w[k] == 0.0 {
                                continue;
                            }
                            let node = joints.get(usize::from(j[k]));
                            if node.is_some_and(|n| neutral.contains(n)) {
                                continue; // Blender's stand-in for "no bone"
                            }
                            let bone = node
                                .and_then(|node| joint_bone.get(node))
                                .copied()
                                .unwrap_or(u16::MAX);
                            slot.push(Influence { bone, weight: w[k] });
                        }
                    }
                    set += 1;
                }
                if set == 0 {
                    self.issue(
                        IssueLevel::Error,
                        Some(label.to_owned()),
                        "the mesh is bound to an armature but has no bone weights".to_owned(),
                        "Weight the mesh to the armature (Ctrl+P > With Automatic Weights, or transfer weights).",
                    );
                    None
                } else {
                    layout.push((Semantic::BlendIndices, 0, "R16G16B16A16_UINT"));
                    layout.push((Semantic::BlendWeights, 0, "R32G32B32A32_FLOAT"));
                    Some(per_vertex)
                }
            }
            None => None,
        };

        let mut morphs = Vec::new();
        for (i, (pos, nrm, _tan)) in reader.read_morph_targets().enumerate() {
            let name = names
                .get(i)
                .cloned()
                .unwrap_or_else(|| format!("morph_{i}"));
            let positions: Vec<[f32; 3]> = pos.map(Iterator::collect).unwrap_or_default();
            let normals: Vec<[f32; 3]> = nrm.map(Iterator::collect).unwrap_or_default();
            morphs.push(MorphDelta {
                name,
                positions: if positions.is_empty() {
                    vec![[0.0; 3]; n]
                } else {
                    positions
                },
                normals,
            });
        }

        let bb = prim.bounding_box();
        Ok(MeshPart {
            name: label.to_owned(),
            lod_mask: 1,
            material: 0,
            layout: VertexLayout::from_triples(&layout),
            positions,
            normals,
            tangents,
            uv_sets,
            indices,
            skin: skin_data,
            max_influences: None,
            bounds: Some(Aabb {
                min: bb.min,
                max: bb.max,
            }),
            morphs,
        })
    }
}

/// Blender's glTF exporter weights vertices that have no bone weight to an added root joint
/// named `neutral_bone`. It is not a bone of the character: those vertices have no influence.
fn is_neutral_bone(node: &gltf::Node<'_>) -> bool {
    node.name() == Some(NEUTRAL_BONE) && node.children().next().is_none()
}

/// Name of the joint Blender adds for unweighted vertices.
pub const NEUTRAL_BONE: &str = "neutral_bone";

fn target_names(mesh: &gltf::Mesh<'_>) -> Vec<String> {
    mesh.extras()
        .as_ref()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw.get()).ok())
        .and_then(|v| {
            v.get("targetNames").and_then(|t| t.as_array()).map(|a| {
                a.iter()
                    .map(|s| s.as_str().unwrap_or_default().to_owned())
                    .collect()
            })
        })
        .unwrap_or_default()
}

fn bake_transform(part: &mut MeshPart, m: &Mat4) {
    let nm = math::normal_matrix(m).unwrap_or(math::IDENTITY);
    for p in &mut part.positions {
        *p = math::point(m, *p);
    }
    for n in &mut part.normals {
        *n = math::normalize(math::vector(&nm, *n));
    }
    for t in &mut part.tangents {
        let v = math::normalize(math::vector(m, [t[0], t[1], t[2]]));
        *t = [v[0], v[1], v[2], t[3]];
    }
    for morph in &mut part.morphs {
        for d in &mut morph.positions {
            *d = math::vector(m, *d);
        }
        for d in &mut morph.normals {
            *d = math::vector(&nm, *d);
        }
    }
    part.bounds = super::compare::compute_bounds(&part.positions);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lod_suffix() {
        assert_eq!(split_lod("Body_LOD2"), ("Body".to_owned(), Some(2)));
        assert_eq!(split_lod("Body_lod0"), ("Body".to_owned(), Some(0)));
        assert_eq!(split_lod("Body"), ("Body".to_owned(), None));
        assert_eq!(split_lod("Body_LODx"), ("Body_LODx".to_owned(), None));
    }

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("a%20b.bin"), "a b.bin");
        assert_eq!(percent_decode("plain.bin"), "plain.bin");
    }
}
