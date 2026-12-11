//! `synthetic-v1`: a lossless test layout.
//!
//! It is a valid `'Grub'` bundle with one `Modl` blob whose version, `254.1`, no game uses.
//! The blob holds every field of a [`MeshModel`] as little-endian `f32`/integers. It exists so
//! the compiler, decoder registry, round-trip checks and the Blender add-on tests can run end to
//! end before the game's own layout is known. The game cannot load it, and `fablex check` reports
//! any shipped file in this layout as `FX-E236`.

use forzatech_formats::{Endianness, GrubBundle, GrubBundleBuilder};

use super::ModelbinLayout;
use crate::mesh::model::{
    Aabb, Bone, Influence, MaterialBinding, MeshModel, MeshPart, MorphDelta, Semantic, Skeleton,
    Transform, VertexElement, VertexLayout,
};

/// `Modl` blob major version used by this layout.
pub const MODL_MAJOR: u8 = 254;
/// `Modl` blob minor version used by this layout.
pub const MODL_MINOR: u8 = 1;
/// Payload magic.
const MAGIC: &[u8; 8] = b"FXSYNTH\0";
/// Text stored as the blob's `Name` metadata, so `fablex mesh info` shows what the file is.
pub const NAME: &str = "FableExt synthetic-v1 (test layout, not a game file)";

/// The synthetic test layout.
#[derive(Debug, Clone, Copy)]
pub struct SyntheticV1;

impl ModelbinLayout for SyntheticV1 {
    fn id(&self) -> &'static str {
        "synthetic-v1"
    }

    fn summary(&self) -> &'static str {
        "lossless test layout for tooling tests; the game cannot load it"
    }

    fn loads_in_game(&self) -> bool {
        false
    }

    fn write(&self, model: &MeshModel) -> Result<Vec<u8>, String> {
        let payload = encode(model)?;
        let mut builder = GrubBundleBuilder::new_v1_1(Endianness::Little);
        builder.add_blob(
            *b"Modl",
            MODL_MAJOR,
            MODL_MINOR,
            payload,
            &[(*b"Name", 0, NAME.as_bytes())],
        );
        builder
            .build()
            .map_err(|e| format!("failed to build bundle: {e}"))
    }
}

/// `true` when the bundle is in this layout.
#[must_use]
pub fn is_synthetic(bundle: &GrubBundle<'_>) -> bool {
    bundle.blobs.iter().any(|b| {
        &b.tag == b"Modl" && b.version_major == MODL_MAJOR && b.version_minor == MODL_MINOR
    })
}

/// Decoder entry point registered in [`crate::mesh::decode::DECODERS`].
///
/// # Errors
/// Returns a one-line reason when the payload is truncated or malformed.
pub fn decode(bundle: &GrubBundle<'_>) -> Result<MeshModel, String> {
    let blob = bundle
        .blobs
        .iter()
        .find(|b| &b.tag == b"Modl")
        .ok_or("no Modl blob")?;
    decode_payload(blob.data)
}

// ---------------------------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------------------------

struct W(Vec<u8>);

impl W {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn i32(&mut self, v: i32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f32s(&mut self, v: &[f32]) {
        for x in v {
            self.f32(*x);
        }
    }
    fn len(&mut self, n: usize) -> Result<(), String> {
        self.u32(u32::try_from(n).map_err(|_| "too many elements".to_owned())?);
        Ok(())
    }
    fn str(&mut self, s: &str) -> Result<(), String> {
        self.len(s.len())?;
        self.0.extend_from_slice(s.as_bytes());
        Ok(())
    }
    fn vec3s(&mut self, v: &[[f32; 3]]) -> Result<(), String> {
        self.len(v.len())?;
        for x in v {
            self.f32s(x);
        }
        Ok(())
    }
    fn layout(&mut self, l: &VertexLayout) -> Result<(), String> {
        self.len(l.elements.len())?;
        for e in &l.elements {
            self.u8(semantic_code(e.semantic));
            self.u8(e.index);
            self.str(&e.format)?;
        }
        Ok(())
    }
}

fn semantic_code(s: Semantic) -> u8 {
    match s {
        Semantic::Position => 0,
        Semantic::Normal => 1,
        Semantic::Tangent => 2,
        Semantic::Bitangent => 3,
        Semantic::Color => 4,
        Semantic::TexCoord => 5,
        Semantic::BlendIndices => 6,
        Semantic::BlendWeights => 7,
        Semantic::Other => 8,
    }
}

fn semantic_from(c: u8) -> Result<Semantic, String> {
    Ok(match c {
        0 => Semantic::Position,
        1 => Semantic::Normal,
        2 => Semantic::Tangent,
        3 => Semantic::Bitangent,
        4 => Semantic::Color,
        5 => Semantic::TexCoord,
        6 => Semantic::BlendIndices,
        7 => Semantic::BlendWeights,
        8 => Semantic::Other,
        _ => return Err(format!("unknown semantic code {c}")),
    })
}

/// Serializes a model into the `Modl` payload.
///
/// # Errors
/// Returns an error when a count does not fit in 32 bits.
pub fn encode(model: &MeshModel) -> Result<Vec<u8>, String> {
    let mut w = W(Vec::new());
    w.0.extend_from_slice(MAGIC);
    w.u32(1);

    w.len(model.materials.len())?;
    for m in &model.materials {
        w.str(&m.name)?;
        match &m.expected_layout {
            Some(l) => {
                w.u8(1);
                w.layout(l)?;
            }
            None => w.u8(0),
        }
    }

    match &model.skeleton {
        Some(sk) => {
            w.u8(1);
            w.len(sk.bones.len())?;
            for b in &sk.bones {
                w.str(&b.name)?;
                w.i32(b.parent.map_or(-1, i32::from));
                w.f32s(&b.rest.translation);
                w.f32s(&b.rest.rotation);
                w.f32s(&b.rest.scale);
            }
        }
        None => w.u8(0),
    }

    w.len(model.morph_targets.len())?;
    for n in &model.morph_targets {
        w.str(n)?;
    }

    w.len(model.meshes.len())?;
    for p in &model.meshes {
        w.str(&p.name)?;
        w.u8(p.lod_mask);
        w.len(p.material)?;
        w.layout(&p.layout)?;
        w.vec3s(&p.positions)?;
        w.vec3s(&p.normals)?;
        w.len(p.tangents.len())?;
        for t in &p.tangents {
            w.f32s(t);
        }
        w.len(p.uv_sets.len())?;
        for set in &p.uv_sets {
            w.len(set.len())?;
            for uv in set {
                w.f32s(uv);
            }
        }
        w.len(p.indices.len())?;
        for i in &p.indices {
            w.u32(*i);
        }
        match &p.skin {
            Some(skin) => {
                w.u8(1);
                w.len(skin.len())?;
                for v in skin {
                    w.len(v.len())?;
                    for inf in v {
                        w.u16(inf.bone);
                        w.f32(inf.weight);
                    }
                }
            }
            None => w.u8(0),
        }
        match p.max_influences {
            Some(m) => {
                w.u8(1);
                w.u8(m);
            }
            None => w.u8(0),
        }
        match &p.bounds {
            Some(b) => {
                w.u8(1);
                w.f32s(&b.min);
                w.f32s(&b.max);
            }
            None => w.u8(0),
        }
        w.len(p.morphs.len())?;
        for m in &p.morphs {
            w.str(&m.name)?;
            w.vec3s(&m.positions)?;
            w.vec3s(&m.normals)?;
        }
    }
    Ok(w.0)
}

// ---------------------------------------------------------------------------------------------
// Decoding
// ---------------------------------------------------------------------------------------------

struct R<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> R<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|&e| e <= self.data.len())
            .ok_or_else(|| format!("truncated at byte {}", self.pos))?;
        let s = &self.data[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn arr<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let mut a = [0u8; N];
        a.copy_from_slice(self.take(N)?);
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.arr()?))
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.arr()?))
    }
    fn i32(&mut self) -> Result<i32, String> {
        Ok(i32::from_le_bytes(self.arr()?))
    }
    fn f32(&mut self) -> Result<f32, String> {
        Ok(f32::from_le_bytes(self.arr()?))
    }
    /// A count, refused when the remaining bytes could not hold `min_size` bytes per element.
    fn len(&mut self, min_size: usize) -> Result<usize, String> {
        let n = self.u32()? as usize;
        if n.saturating_mul(min_size.max(1)) > self.data.len() - self.pos {
            return Err(format!(
                "count {n} at byte {} is larger than the data",
                self.pos
            ));
        }
        Ok(n)
    }
    fn str(&mut self) -> Result<String, String> {
        let n = self.len(1)?;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| "string is not UTF-8".to_owned())
    }
    fn f3(&mut self) -> Result<[f32; 3], String> {
        Ok([self.f32()?, self.f32()?, self.f32()?])
    }
    fn f4(&mut self) -> Result<[f32; 4], String> {
        Ok([self.f32()?, self.f32()?, self.f32()?, self.f32()?])
    }
    fn vec3s(&mut self) -> Result<Vec<[f32; 3]>, String> {
        let n = self.len(12)?;
        (0..n).map(|_| self.f3()).collect()
    }
    fn layout(&mut self) -> Result<VertexLayout, String> {
        let n = self.len(6)?;
        let mut elements = Vec::with_capacity(n);
        for _ in 0..n {
            let semantic = semantic_from(self.u8()?)?;
            let index = self.u8()?;
            let format = self.str()?;
            elements.push(VertexElement {
                semantic,
                index,
                format,
            });
        }
        Ok(VertexLayout { elements })
    }
}

/// Parses a `Modl` payload written by [`encode`].
///
/// # Errors
/// Returns a one-line reason when the payload is truncated or malformed.
pub fn decode_payload(data: &[u8]) -> Result<MeshModel, String> {
    let mut r = R { data, pos: 0 };
    if &r.arr::<8>()? != MAGIC {
        return Err("not a synthetic-v1 payload".to_owned());
    }
    let version = r.u32()?;
    if version != 1 {
        return Err(format!("unsupported synthetic payload version {version}"));
    }

    let n = r.len(5)?;
    let mut materials = Vec::with_capacity(n);
    for _ in 0..n {
        let name = r.str()?;
        let expected_layout = if r.u8()? == 1 {
            Some(r.layout()?)
        } else {
            None
        };
        materials.push(MaterialBinding {
            name,
            expected_layout,
        });
    }

    let skeleton = if r.u8()? == 1 {
        let n = r.len(44)?;
        let mut bones = Vec::with_capacity(n);
        for _ in 0..n {
            let name = r.str()?;
            let parent = r.i32()?;
            let parent = if parent < 0 {
                None
            } else {
                Some(u16::try_from(parent).map_err(|_| "parent index out of range")?)
            };
            let rest = Transform {
                translation: r.f3()?,
                rotation: r.f4()?,
                scale: r.f3()?,
            };
            bones.push(Bone { name, parent, rest });
        }
        Some(Skeleton { bones })
    } else {
        None
    };

    let n = r.len(4)?;
    let morph_targets = (0..n).map(|_| r.str()).collect::<Result<Vec<_>, _>>()?;

    let n = r.len(16)?;
    let mut meshes = Vec::with_capacity(n);
    for _ in 0..n {
        let name = r.str()?;
        let lod_mask = r.u8()?;
        let material = r.u32()? as usize;
        let layout = r.layout()?;
        let positions = r.vec3s()?;
        let normals = r.vec3s()?;
        let nt = r.len(16)?;
        let tangents = (0..nt).map(|_| r.f4()).collect::<Result<Vec<_>, _>>()?;
        let ns = r.len(4)?;
        let mut uv_sets = Vec::with_capacity(ns);
        for _ in 0..ns {
            let nu = r.len(8)?;
            uv_sets.push(
                (0..nu)
                    .map(|_| Ok([r.f32()?, r.f32()?]))
                    .collect::<Result<Vec<_>, String>>()?,
            );
        }
        let ni = r.len(4)?;
        let indices = (0..ni).map(|_| r.u32()).collect::<Result<Vec<_>, _>>()?;
        let skin = if r.u8()? == 1 {
            let nv = r.len(4)?;
            let mut skin = Vec::with_capacity(nv);
            for _ in 0..nv {
                let k = r.len(6)?;
                skin.push(
                    (0..k)
                        .map(|_| {
                            Ok(Influence {
                                bone: r.u16()?,
                                weight: r.f32()?,
                            })
                        })
                        .collect::<Result<Vec<_>, String>>()?,
                );
            }
            Some(skin)
        } else {
            None
        };
        let max_influences = if r.u8()? == 1 { Some(r.u8()?) } else { None };
        let bounds = if r.u8()? == 1 {
            Some(Aabb {
                min: r.f3()?,
                max: r.f3()?,
            })
        } else {
            None
        };
        let nm = r.len(12)?;
        let mut morphs = Vec::with_capacity(nm);
        for _ in 0..nm {
            morphs.push(MorphDelta {
                name: r.str()?,
                positions: r.vec3s()?,
                normals: r.vec3s()?,
            });
        }
        meshes.push(MeshPart {
            name,
            lod_mask,
            material,
            layout,
            positions,
            normals,
            tangents,
            uv_sets,
            indices,
            skin,
            max_influences,
            bounds,
            morphs,
        });
    }
    if r.pos != data.len() {
        return Err(format!("{} trailing bytes", data.len() - r.pos));
    }
    Ok(MeshModel {
        meshes,
        skeleton,
        materials,
        morph_targets,
    })
}
