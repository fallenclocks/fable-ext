//! glTF 2.0 writer: [`MeshModel`] to `.glb` (or `.gltf` with an embedded buffer).
//!
//! The output follows the same conventions [`super::gltf_in`] reads, so `export` then `build`
//! is lossless: parts that share a name become one node with one primitive per part, bones become
//! joint nodes with their rest pose and one skin, morph names go in `mesh.extras.targetNames`.

use base64::Engine as _;
use serde_json::{json, Map, Value};

use super::math;
use super::model::{MeshModel, MeshPart};

const FLOAT: u32 = 5126;
const UNSIGNED_SHORT: u32 = 5123;
const UNSIGNED_INT: u32 = 5125;
const ARRAY_BUFFER: u32 = 34962;
const ELEMENT_ARRAY_BUFFER: u32 = 34963;

/// What to write.
#[derive(Debug, Clone, Copy, Default)]
pub struct ExportOptions {
    /// Write the skeleton only (joints and skin, no meshes): the target skeleton an author
    /// skins against.
    pub skeleton_only: bool,
}

/// Writes binary glTF.
///
/// # Errors
/// Returns a one-line reason when the model cannot be represented (too many bones, bad data).
pub fn to_glb(model: &MeshModel, opts: ExportOptions) -> Result<Vec<u8>, String> {
    let (doc, bin) = build(model, opts, false)?;
    let mut json_bytes =
        serde_json::to_vec(&doc).map_err(|e| format!("failed to serialize glTF: {e}"))?;
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }
    let mut bin = bin;
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let total = 12 + 8 + json_bytes.len() + if bin.is_empty() { 0 } else { 8 + bin.len() };
    let total = u32::try_from(total).map_err(|_| "glTF output is larger than 4 GiB".to_owned())?;
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(&u32_len(json_bytes.len())?.to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&json_bytes);
    if !bin.is_empty() {
        out.extend_from_slice(&u32_len(bin.len())?.to_le_bytes());
        out.extend_from_slice(b"BIN\0");
        out.extend_from_slice(&bin);
    }
    Ok(out)
}

/// Writes text glTF with the buffer embedded as a base64 data URI.
///
/// # Errors
/// Same as [`to_glb`].
pub fn to_gltf_embedded(model: &MeshModel, opts: ExportOptions) -> Result<String, String> {
    let (doc, _) = build(model, opts, true)?;
    serde_json::to_string_pretty(&doc).map_err(|e| format!("failed to serialize glTF: {e}"))
}

fn u32_len(n: usize) -> Result<u32, String> {
    u32::try_from(n).map_err(|_| "glTF output is larger than 4 GiB".to_owned())
}

struct Builder {
    bin: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
}

impl Builder {
    fn view(&mut self, bytes: &[u8], target: Option<u32>) -> Result<usize, String> {
        while !self.bin.len().is_multiple_of(4) {
            self.bin.push(0);
        }
        let mut v = json!({
            "buffer": 0,
            "byteOffset": self.bin.len(),
            "byteLength": bytes.len(),
        });
        if let Some(t) = target {
            v["target"] = json!(t);
        }
        self.bin.extend_from_slice(bytes);
        self.views.push(v);
        let _ = u32_len(self.bin.len())?;
        Ok(self.views.len() - 1)
    }

    fn floats<const N: usize>(
        &mut self,
        data: &[[f32; N]],
        kind: &str,
        target: Option<u32>,
        min_max: bool,
    ) -> Result<usize, String> {
        let mut bytes = Vec::with_capacity(data.len() * N * 4);
        for v in data {
            for x in v {
                bytes.extend_from_slice(&x.to_le_bytes());
            }
        }
        let view = self.view(&bytes, target)?;
        let mut acc = json!({
            "bufferView": view,
            "componentType": FLOAT,
            "count": data.len(),
            "type": kind,
        });
        if min_max && !data.is_empty() {
            let mut min = [f32::INFINITY; N];
            let mut max = [f32::NEG_INFINITY; N];
            for v in data {
                for i in 0..N {
                    min[i] = min[i].min(v[i]);
                    max[i] = max[i].max(v[i]);
                }
            }
            acc["min"] = json!(min.to_vec());
            acc["max"] = json!(max.to_vec());
        }
        self.accessors.push(acc);
        Ok(self.accessors.len() - 1)
    }

    fn joints(&mut self, data: &[[u16; 4]]) -> Result<usize, String> {
        let mut bytes = Vec::with_capacity(data.len() * 8);
        for v in data {
            for x in v {
                bytes.extend_from_slice(&x.to_le_bytes());
            }
        }
        let view = self.view(&bytes, Some(ARRAY_BUFFER))?;
        self.accessors.push(json!({
            "bufferView": view,
            "componentType": UNSIGNED_SHORT,
            "count": data.len(),
            "type": "VEC4",
        }));
        Ok(self.accessors.len() - 1)
    }

    fn indices(&mut self, data: &[u32]) -> Result<usize, String> {
        let mut bytes = Vec::with_capacity(data.len() * 4);
        for x in data {
            bytes.extend_from_slice(&x.to_le_bytes());
        }
        let view = self.view(&bytes, Some(ELEMENT_ARRAY_BUFFER))?;
        self.accessors.push(json!({
            "bufferView": view,
            "componentType": UNSIGNED_INT,
            "count": data.len(),
            "type": "SCALAR",
        }));
        Ok(self.accessors.len() - 1)
    }
}

#[allow(clippy::too_many_lines)]
fn build(model: &MeshModel, opts: ExportOptions, embed: bool) -> Result<(Value, Vec<u8>), String> {
    let mut b = Builder {
        bin: Vec::new(),
        views: Vec::new(),
        accessors: Vec::new(),
    };
    let mut nodes: Vec<Value> = Vec::new();
    let mut scene_nodes: Vec<usize> = Vec::new();
    let mut skins: Vec<Value> = Vec::new();

    // Joints first, so joint node index == bone index.
    if let Some(sk) = &model.skeleton {
        let n = sk.bones.len();
        let mut world = vec![math::IDENTITY; n];
        for (i, bone) in sk.bones.iter().enumerate() {
            let local = math::from_trs(&bone.rest);
            world[i] = match bone.parent {
                Some(p) if usize::from(p) < i => math::mul(&world[usize::from(p)], &local),
                Some(p) if usize::from(p) >= n => {
                    return Err(format!(
                        "bone '{}' has a parent index out of range",
                        bone.name
                    ))
                }
                Some(_) => {
                    return Err(format!(
                        "bone '{}' comes before its parent; bones must be in parent-first order",
                        bone.name
                    ))
                }
                None => local,
            };
            let mut node = json!({
                "name": bone.name,
                "translation": bone.rest.translation,
                "rotation": bone.rest.rotation,
                "scale": bone.rest.scale,
            });
            let children: Vec<usize> = sk
                .bones
                .iter()
                .enumerate()
                .filter(|(_, c)| c.parent.map(usize::from) == Some(i))
                .map(|(ci, _)| ci)
                .collect();
            if !children.is_empty() {
                node["children"] = json!(children);
            }
            nodes.push(node);
            if bone.parent.is_none() {
                scene_nodes.push(i);
            }
        }
        if n > 0 {
            let ibms: Vec<[f32; 16]> = world
                .iter()
                .map(|w| math::inverse_affine(w).unwrap_or(math::IDENTITY))
                .collect();
            let ibm = b.floats(&ibms, "MAT4", None, false)?;
            skins.push(json!({
                "name": "skeleton",
                "joints": (0..n).collect::<Vec<_>>(),
                "inverseBindMatrices": ibm,
                "skeleton": scene_nodes.first().copied().unwrap_or(0),
            }));
        }
    }

    let mut meshes: Vec<Value> = Vec::new();
    let mut materials: Vec<Value> = Vec::new();
    if !opts.skeleton_only {
        for m in &model.materials {
            materials.push(json!({
                "name": m.name,
                "pbrMetallicRoughness": { "metallicFactor": 0.0, "roughnessFactor": 1.0 },
            }));
        }
        // Group parts by name, keeping first-seen order.
        let mut groups: Vec<(String, Vec<&MeshPart>)> = Vec::new();
        for part in &model.meshes {
            match groups.iter_mut().find(|(n, _)| *n == part.name) {
                Some((_, v)) => v.push(part),
                None => groups.push((part.name.clone(), vec![part])),
            }
        }
        for (name, parts) in &groups {
            let mut morph_names: Vec<String> = Vec::new();
            for p in parts {
                for m in &p.morphs {
                    if !morph_names.contains(&m.name) {
                        morph_names.push(m.name.clone());
                    }
                }
            }
            let skinned = parts.iter().any(|p| p.skin.is_some()) && !skins.is_empty();
            let mut prims = Vec::new();
            for p in parts {
                prims.push(primitive(&mut b, p, &morph_names, skinned, model)?);
            }
            let mut mesh = json!({ "name": name, "primitives": prims });
            if !morph_names.is_empty() {
                mesh["weights"] = json!(vec![0.0f32; morph_names.len()]);
                mesh["extras"] = json!({ "targetNames": morph_names });
            }
            meshes.push(mesh);
            let mut node = json!({ "name": name, "mesh": meshes.len() - 1 });
            if skinned {
                node["skin"] = json!(0);
            }
            nodes.push(node);
            scene_nodes.push(nodes.len() - 1);
        }
    }

    let mut buffer = json!({ "byteLength": b.bin.len() });
    if embed {
        buffer["uri"] = json!(format!(
            "data:application/octet-stream;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&b.bin)
        ));
    }
    let mut doc = Map::new();
    doc.insert(
        "asset".into(),
        json!({ "version": "2.0", "generator": concat!("fablex ", env!("CARGO_PKG_VERSION")) }),
    );
    doc.insert("scene".into(), json!(0));
    doc.insert("scenes".into(), json!([{ "nodes": scene_nodes }]));
    doc.insert("nodes".into(), Value::Array(nodes));
    if !meshes.is_empty() {
        doc.insert("meshes".into(), Value::Array(meshes));
    }
    if !materials.is_empty() {
        doc.insert("materials".into(), Value::Array(materials));
    }
    if !skins.is_empty() {
        doc.insert("skins".into(), Value::Array(skins));
    }
    if !b.accessors.is_empty() {
        doc.insert("accessors".into(), Value::Array(b.accessors));
        doc.insert("bufferViews".into(), Value::Array(b.views));
        doc.insert("buffers".into(), json!([buffer]));
    }
    Ok((Value::Object(doc), b.bin))
}

fn primitive(
    b: &mut Builder,
    p: &MeshPart,
    morph_names: &[String],
    skinned: bool,
    model: &MeshModel,
) -> Result<Value, String> {
    let n = p.positions.len();
    let mut attrs = Map::new();
    attrs.insert(
        "POSITION".into(),
        json!(b.floats(&p.positions, "VEC3", Some(ARRAY_BUFFER), true)?),
    );
    if p.normals.len() == n && n > 0 {
        attrs.insert(
            "NORMAL".into(),
            json!(b.floats(&p.normals, "VEC3", Some(ARRAY_BUFFER), false)?),
        );
    }
    if p.tangents.len() == n && n > 0 {
        attrs.insert(
            "TANGENT".into(),
            json!(b.floats(&p.tangents, "VEC4", Some(ARRAY_BUFFER), false)?),
        );
    }
    for (i, uv) in p.uv_sets.iter().enumerate() {
        if uv.len() == n {
            attrs.insert(
                format!("TEXCOORD_{i}"),
                json!(b.floats(uv, "VEC2", Some(ARRAY_BUFFER), false)?),
            );
        }
    }
    if skinned {
        let bone_count = model.skeleton.as_ref().map_or(0, |s| s.bones.len());
        let per_vertex: Vec<Vec<(u16, f32)>> = match &p.skin {
            Some(skin) => skin
                .iter()
                .map(|v| {
                    let mut infl: Vec<(u16, f32)> = v
                        .iter()
                        .filter(|i| i.weight != 0.0 && usize::from(i.bone) < bone_count)
                        .map(|i| (i.bone, i.weight))
                        .collect();
                    infl.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
                    infl
                })
                .collect(),
            None => vec![vec![(0, 1.0)]; n],
        };
        let sets = per_vertex
            .iter()
            .map(Vec::len)
            .max()
            .unwrap_or(0)
            .div_ceil(4)
            .max(1);
        for s in 0..sets {
            let mut js = Vec::with_capacity(n);
            let mut ws = Vec::with_capacity(n);
            for v in 0..n {
                let mut j = [0u16; 4];
                let mut w = [0f32; 4];
                if let Some(infl) = per_vertex.get(v) {
                    for k in 0..4 {
                        if let Some(&(bone, weight)) = infl.get(s * 4 + k) {
                            j[k] = bone;
                            w[k] = weight;
                        }
                    }
                }
                js.push(j);
                ws.push(w);
            }
            attrs.insert(format!("JOINTS_{s}"), json!(b.joints(&js)?));
            attrs.insert(
                format!("WEIGHTS_{s}"),
                json!(b.floats(&ws, "VEC4", Some(ARRAY_BUFFER), false)?),
            );
        }
    }
    let mut prim = json!({
        "attributes": attrs,
        "indices": b.indices(&p.indices)?,
        "material": p.material,
        "mode": 4,
    });
    if p.material >= model.materials.len() {
        prim.as_object_mut().map(|o| o.remove("material"));
    }
    if !morph_names.is_empty() {
        let mut targets = Vec::new();
        for name in morph_names {
            let morph = p.morphs.iter().find(|m| &m.name == name);
            let zeros = vec![[0.0f32; 3]; n];
            let positions = morph
                .filter(|m| m.positions.len() == n)
                .map_or(&zeros, |m| &m.positions);
            let mut t = Map::new();
            t.insert(
                "POSITION".into(),
                json!(b.floats(positions, "VEC3", Some(ARRAY_BUFFER), true)?),
            );
            if let Some(m) = morph.filter(|m| m.normals.len() == n && n > 0) {
                t.insert(
                    "NORMAL".into(),
                    json!(b.floats(&m.normals, "VEC3", Some(ARRAY_BUFFER), false)?),
                );
            }
            targets.push(Value::Object(t));
        }
        prim["targets"] = json!(targets);
    }
    Ok(prim)
}
