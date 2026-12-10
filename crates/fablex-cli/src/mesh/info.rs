//! `fablex mesh info`: what is in one `.modelbin`, as text or JSON
//! (`schemas/mesh_info.schema.json`).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use forzatech_formats::{Endianness, GrubBundle, ModelBinTag};
use serde::Serialize;

use super::decode::{decode, DecodeOutcome};
use super::model::{Aabb, MeshModel, VertexElement};
use super::tag_label;

/// Version of the `mesh info` JSON report.
pub const MESH_INFO_SCHEMA_VERSION: u32 = 1;

/// Top-level `fablex mesh info --json` report.
#[derive(Debug, Clone, Serialize)]
pub struct MeshInfoReport {
    /// Always [`MESH_INFO_SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Always `"mesh_info"`.
    pub report: &'static str,
    /// File path as given.
    pub file: String,
    /// Archive member, when read with `--entry`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    /// Bundle header.
    pub bundle: BundleInfo,
    /// Blob table, in file order.
    pub blobs: Vec<BlobInfo>,
    /// Blob count per tag.
    pub tag_counts: BTreeMap<String, usize>,
    /// Tags this tool does not recognize, sorted.
    pub unknown_tags: Vec<String>,
    /// Decoded model contents, or why they are not available.
    pub decoded: DecodedInfo,
}

/// Bundle header facts.
#[derive(Debug, Clone, Serialize)]
pub struct BundleInfo {
    /// Byte order.
    pub endian: Endianness,
    /// `major.minor`.
    pub version: String,
    /// `true` for a bundle version this parser was built against.
    pub known_version: bool,
    /// Declared header size (0 when the version has none).
    pub header_size: u32,
    /// Declared total size (0 when the version has none).
    pub total_size: u32,
    /// Number of blobs.
    pub blob_count: u32,
    /// File size in bytes.
    pub file_size: usize,
}

/// One blob.
#[derive(Debug, Clone, Serialize)]
pub struct BlobInfo {
    /// Position in the blob table.
    pub index: usize,
    /// 4CC tag (ASCII, or `0x` + 8 hex digits).
    pub tag: String,
    /// `true` when the tag is one this tool knows.
    pub known_tag: bool,
    /// `major.minor`.
    pub version: String,
    /// Payload offset in the file.
    pub offset: usize,
    /// Payload size.
    pub size: usize,
    /// `Name` metadata, when present and valid UTF-8.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Metadata entries.
    pub metadata: Vec<MetadataInfo>,
}

/// One metadata entry on a blob.
#[derive(Debug, Clone, Serialize)]
pub struct MetadataInfo {
    /// 4CC tag.
    pub tag: String,
    /// 4-bit version.
    pub version: u8,
    /// Payload size.
    pub size: usize,
}

/// Decoded contents, or the reason there are none.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DecodedInfo {
    /// No decoder for this version yet. Nothing below the blob table is guessed.
    NotDecoded {
        /// Why.
        reason: String,
    },
    /// A decoder read the model.
    Decoded(DecodedModelInfo),
}

/// Summary of a decoded model.
#[derive(Debug, Clone, Serialize)]
pub struct DecodedModelInfo {
    /// Mesh parts.
    pub meshes: Vec<MeshSummary>,
    /// Skeleton, if any.
    pub skeleton: Option<SkeletonSummary>,
    /// Material names in index order.
    pub materials: Vec<String>,
    /// Morph target names.
    pub morph_targets: Vec<String>,
}

/// One mesh part.
#[derive(Debug, Clone, Serialize)]
pub struct MeshSummary {
    /// Mesh name.
    pub name: String,
    /// LOD bit mask.
    pub lod_mask: u8,
    /// Vertex count.
    pub vertex_count: usize,
    /// Triangle count.
    pub triangle_count: usize,
    /// Vertex layout.
    pub vertex_layout: Vec<VertexElement>,
    /// Material name (or `null` when the index is out of range).
    pub material: Option<String>,
    /// Number of UV sets.
    pub uv_sets: usize,
    /// `true` when skinned.
    pub skinned: bool,
    /// Most non-zero influences on any vertex.
    pub max_influences_used: usize,
    /// Declared bounds.
    pub bounds: Option<Aabb>,
}

/// Skeleton summary.
#[derive(Debug, Clone, Serialize)]
pub struct SkeletonSummary {
    /// Bone count.
    pub bone_count: usize,
    /// Bones in index order.
    pub bones: Vec<BoneSummary>,
}

/// One bone.
#[derive(Debug, Clone, Serialize)]
pub struct BoneSummary {
    /// Name.
    pub name: String,
    /// Parent index.
    pub parent: Option<u16>,
}

/// Builds the report for a parsed bundle.
#[must_use]
pub fn build_report(file: &str, entry: Option<&str>, bundle: &GrubBundle<'_>) -> MeshInfoReport {
    let outcome = decode(bundle);
    build_report_with(file, entry, bundle, outcome)
}

/// Builds the report with an already computed decode outcome.
#[must_use]
pub fn build_report_with(
    file: &str,
    entry: Option<&str>,
    bundle: &GrubBundle<'_>,
    outcome: DecodeOutcome,
) -> MeshInfoReport {
    let h = &bundle.header;
    let mut tag_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut unknown: BTreeMap<String, ()> = BTreeMap::new();
    let blobs = bundle
        .blobs
        .iter()
        .map(|b| {
            let tag = tag_label(b.tag);
            let known = !ModelBinTag::from_fourcc(b.tag).is_unknown();
            *tag_counts.entry(tag.clone()).or_default() += 1;
            if !known {
                unknown.insert(tag.clone(), ());
            }
            BlobInfo {
                index: b.index,
                tag,
                known_tag: known,
                version: format!("{}.{}", b.version_major, b.version_minor),
                offset: b.data_offset,
                size: b.data.len(),
                name: b.name_utf8(),
                metadata: b
                    .metadata
                    .iter()
                    .map(|m| MetadataInfo {
                        tag: tag_label(m.tag),
                        version: m.version,
                        size: m.data.len(),
                    })
                    .collect(),
            }
        })
        .collect();
    MeshInfoReport {
        schema_version: MESH_INFO_SCHEMA_VERSION,
        report: "mesh_info",
        file: file.to_owned(),
        entry: entry.map(str::to_owned),
        bundle: BundleInfo {
            endian: h.endian,
            version: format!("{}.{}", h.version_major, h.version_minor),
            known_version: h.known_version,
            header_size: h.header_size,
            total_size: h.total_size,
            blob_count: h.blob_count,
            file_size: bundle.total_bytes,
        },
        blobs,
        tag_counts,
        unknown_tags: unknown.into_keys().collect(),
        decoded: match outcome {
            DecodeOutcome::NotDecoded { reason } => DecodedInfo::NotDecoded { reason },
            DecodeOutcome::Decoded(model) => DecodedInfo::Decoded(summarize(&model)),
        },
    }
}

/// Summarizes a decoded model (names and counts only).
#[must_use]
pub fn summarize(model: &MeshModel) -> DecodedModelInfo {
    DecodedModelInfo {
        meshes: model
            .meshes
            .iter()
            .map(|m| MeshSummary {
                name: m.name.clone(),
                lod_mask: m.lod_mask,
                vertex_count: m.vertex_count(),
                triangle_count: m.triangle_count(),
                vertex_layout: m.layout.elements.clone(),
                material: model.materials.get(m.material).map(|x| x.name.clone()),
                uv_sets: m.uv_sets.len(),
                skinned: m.skin.is_some(),
                max_influences_used: m.max_influences_used(),
                bounds: m.bounds,
            })
            .collect(),
        skeleton: model.skeleton.as_ref().map(|s| SkeletonSummary {
            bone_count: s.bones.len(),
            bones: s
                .bones
                .iter()
                .map(|b| BoneSummary {
                    name: b.name.clone(),
                    parent: b.parent,
                })
                .collect(),
        }),
        materials: model.materials.iter().map(|m| m.name.clone()).collect(),
        morph_targets: model.morph_targets.clone(),
    }
}

/// Human-readable form of the report.
#[must_use]
pub fn render_text(r: &MeshInfoReport) -> String {
    let mut s = String::new();
    match &r.entry {
        Some(e) => {
            let _ = writeln!(s, "File: {}!{e}", r.file);
        }
        None => {
            let _ = writeln!(s, "File: {}", r.file);
        }
    }
    let b = &r.bundle;
    let _ = writeln!(
        s,
        "Bundle: 'Grub' v{}{} ({:?} endian), {} blobs, {} bytes",
        b.version,
        if b.known_version {
            ""
        } else {
            " (newer than this tool knows)"
        },
        b.endian,
        b.blob_count,
        b.file_size
    );
    let _ = writeln!(s, "Blobs:");
    for blob in &r.blobs {
        let meta: Vec<String> = blob
            .metadata
            .iter()
            .map(|m| format!("{}/v{} {}B", m.tag, m.version, m.size))
            .collect();
        let _ = writeln!(
            s,
            "  #{:<3} {}{} v{:<6} {:>10} bytes{}{}",
            blob.index,
            blob.tag,
            if blob.known_tag { " " } else { "?" },
            blob.version,
            blob.size,
            blob.name
                .as_deref()
                .map(|n| format!("  name={n:?}"))
                .unwrap_or_default(),
            if meta.is_empty() {
                String::new()
            } else {
                format!("  meta=[{}]", meta.join(", "))
            }
        );
    }
    if !r.unknown_tags.is_empty() {
        let _ = writeln!(s, "Unknown tags: {}", r.unknown_tags.join(", "));
    }
    match &r.decoded {
        DecodedInfo::NotDecoded { reason } => {
            let _ = writeln!(
                s,
                "Meshes, skeleton, morphs: not decoded ({reason}). Run `fablex mesh survey` on the game folder and share the report to help add a decoder."
            );
        }
        DecodedInfo::Decoded(d) => {
            let _ = writeln!(s, "Meshes ({}):", d.meshes.len());
            for m in &d.meshes {
                let _ = writeln!(
                    s,
                    "  {} lods=0b{:08b} verts={} tris={} uv_sets={} skinned={} material={}",
                    m.name,
                    m.lod_mask,
                    m.vertex_count,
                    m.triangle_count,
                    m.uv_sets,
                    m.skinned,
                    m.material.as_deref().unwrap_or("(missing)")
                );
            }
            match &d.skeleton {
                Some(sk) => {
                    let _ = writeln!(s, "Skeleton: {} bones", sk.bone_count);
                }
                None => {
                    let _ = writeln!(s, "Skeleton: none");
                }
            }
            if !d.morph_targets.is_empty() {
                let _ = writeln!(s, "Morph targets: {}", d.morph_targets.join(", "));
            }
        }
    }
    s
}
