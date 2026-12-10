//! ForzaTech `.materialbin` and `.shaderbin` (Grub, `MATL`/`MATI`, `DXBC`, `SHDR`/`DXIL`) inspectors.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::error::FormatError;
use crate::modelbin::{trim_nul_utf8, GrubBundle, GrubBundleBuilder, GRUB_MAGIC_BE, GRUB_MAGIC_LE};
use crate::reader::{checked_capacity, format_fourcc, hex_encode, ByteReader, Endianness};

/// Maximum number of chunks accepted in a standalone material or DXBC shader container.
pub const MAX_MATERIAL_OR_SHADER_CHUNKS: usize = 1_024;

/// Maximum cumulative inner `DXBC` chunks inspected across all blobs in a `'Grub'` `.shaderbin`.
pub const MAX_GRUB_INNER_DXBC_CHUNKS: usize = 16_384;

/// Standalone material header magic (`b"MATL"`).
pub const MATL_MAGIC: [u8; 4] = *b"MATL";

/// Standalone material instance header magic (`b"MATI"`).
pub const MATI_MAGIC: [u8; 4] = *b"MATI";

/// Little-endian reversed `MATI` magic (`b"ITAM"`).
pub const MATI_MAGIC_LE: [u8; 4] = *b"ITAM";

/// Microsoft DirectX Bytecode container magic (`b"DXBC"`).
pub const DXBC_MAGIC: [u8; 4] = *b"DXBC";

/// Direct shader chunk header magic (`b"SHDR"`).
pub const SHDR_MAGIC: [u8; 4] = *b"SHDR";

/// Direct DXIL header magic (`b"DXIL"`).
pub const DXIL_MAGIC: [u8; 4] = *b"DXIL";

/// Container layout detected for a `.materialbin` asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialContainerKind {
    /// ForzaTech `'Grub'` bundle wrapping `MATI`/`MatI`/`MTPR`/shader chunks.
    GrubBundle,
    /// Standalone `MATL` chunk container.
    StandaloneMatl,
    /// Standalone `MATI` / `ITAM` chunk container.
    StandaloneMati,
}

/// Summary of one chunk inside a `.materialbin` file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialChunkInfo {
    /// Human-readable 4CC tag.
    pub tag: String,
    /// Raw canonical 4CC tag bytes.
    pub tag_raw: [u8; 4],
    /// Chunk major version number.
    pub version_major: u16,
    /// Chunk minor version number.
    pub version_minor: u16,
    /// Offset of the chunk payload in bytes.
    pub data_offset: usize,
    /// Length of the chunk payload in bytes.
    pub data_size: usize,
    /// Optional decoded `"Name"` metadata string.
    pub name: Option<String>,
}

/// Parsed summary of a `.materialbin` asset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialSummary {
    /// Container layout detected.
    pub container_kind: MaterialContainerKind,
    /// Major version number of the material container.
    pub version_major: u16,
    /// Minor version number of the material container.
    pub version_minor: u16,
    /// Number of chunks parsed.
    pub chunk_count: usize,
    /// Ordered chunk metadata list.
    pub chunks: Vec<MaterialChunkInfo>,
    /// Referenced texture/shader names extracted from `Name`/`TRef` metadata when available.
    pub resource_paths: Vec<String>,
    /// Total inspected input length in bytes.
    pub total_bytes: usize,
}

/// Container layout detected for a `.shaderbin` asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShaderContainerKind {
    /// Microsoft `DXBC` shader container (SM5/SM6 DXIL).
    Dxbc,
    /// Direct `SHDR` binary header.
    DirectShdr,
    /// Direct `DXIL` binary header.
    DirectDxil,
    /// ForzaTech `'Grub'` bundle wrapping shader blobs.
    GrubBundle,
}

/// Summary of a single chunk inside a `.shaderbin` container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShaderChunkInfo {
    /// Human-readable 4CC chunk tag (e.g. `"DXIL"`, `"SHDR"`, `"SHEX"`, `"RDEF"`).
    pub tag: String,
    /// Raw 4CC bytes.
    pub tag_raw: [u8; 4],
    /// Byte offset of chunk start in the input buffer.
    pub offset: usize,
    /// Payload size in bytes.
    pub size: usize,
}

/// Parsed summary of a `.shaderbin` asset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShaderSummary {
    /// Container layout detected.
    pub container_kind: ShaderContainerKind,
    /// Version string (e.g. `"1.0"` or `"1.1"`).
    pub version: String,
    /// Hex-encoded 16-byte DXBC digest when present.
    pub digest_hex: Option<String>,
    /// Number of shader chunks/blobs discovered.
    pub chunk_count: usize,
    /// Ordered shader chunks.
    pub chunks: Vec<ShaderChunkInfo>,
    /// `true` if a `DXIL` or `ILDB` bytecode chunk was present.
    pub has_dxil: bool,
    /// `true` if a `SHDR` or `SHEX` DXBC bytecode chunk was present.
    pub has_dxbc_bytecode: bool,
    /// Total inspected input length in bytes.
    pub total_bytes: usize,
}

/// Parses a `.materialbin` asset (`'Grub'` bundle or standalone `MATL`/`MATI` container).
pub fn parse_materialbin(bytes: &[u8]) -> Result<MaterialSummary, FormatError> {
    if bytes.len() < 4 {
        return Err(FormatError::Truncated {
            context: "materialbin.magic",
            offset: 0,
            needed: 4,
            available: bytes.len(),
        });
    }

    let magic = [bytes[0], bytes[1], bytes[2], bytes[3]];
    if magic == GRUB_MAGIC_LE || magic == GRUB_MAGIC_BE {
        let bundle = GrubBundle::parse(bytes)?;
        let mut chunks = Vec::with_capacity(bundle.blobs.len());
        let mut seen_paths: HashSet<&str> = HashSet::new();
        let mut resource_paths = Vec::new();
        for blob in &bundle.blobs {
            let name_str = blob.name_str();
            if let Some(n) = name_str {
                if !n.is_empty() && seen_paths.insert(n) {
                    resource_paths.push(n.to_owned());
                }
            }
            for meta in &blob.metadata {
                if meta.tag == *b"TRef" {
                    if let Some(s) = trim_nul_utf8(meta.data) {
                        if !s.is_empty() && seen_paths.insert(s) {
                            resource_paths.push(s.to_owned());
                        }
                    }
                }
            }
            chunks.push(MaterialChunkInfo {
                tag: format_fourcc(blob.tag),
                tag_raw: blob.tag,
                version_major: u16::from(blob.version_major),
                version_minor: u16::from(blob.version_minor),
                data_offset: blob.data_offset,
                data_size: blob.data.len(),
                name: name_str.map(ToOwned::to_owned),
            });
        }
        return Ok(MaterialSummary {
            container_kind: MaterialContainerKind::GrubBundle,
            version_major: u16::from(bundle.header.version_major),
            version_minor: u16::from(bundle.header.version_minor),
            chunk_count: chunks.len(),
            chunks,
            resource_paths,
            total_bytes: bytes.len(),
        });
    }

    let container_kind = match magic {
        MATL_MAGIC => MaterialContainerKind::StandaloneMatl,
        MATI_MAGIC | MATI_MAGIC_LE => MaterialContainerKind::StandaloneMati,
        _ => {
            return Err(FormatError::InvalidMagic {
                format: "materialbin",
                expected: "b\"burG\", b\"Grub\", b\"MATL\", b\"MATI\", or b\"ITAM\"",
                found: magic.to_vec(),
            });
        }
    };

    let mut reader = ByteReader::new(bytes);
    reader.skip(4, "materialbin.standalone.magic")?;
    let version_major = reader.read_u16_le("materialbin.standalone.version_major")?;
    let version_minor = reader.read_u16_le("materialbin.standalone.version_minor")?;
    let chunk_count = reader.read_u32_le("materialbin.standalone.chunk_count")? as usize;

    let cap = checked_capacity(
        chunk_count,
        8,
        reader.remaining(),
        MAX_MATERIAL_OR_SHADER_CHUNKS,
        "materialbin.standalone.chunks",
    )?;
    let mut chunks = Vec::with_capacity(cap);
    for _ in 0..chunk_count {
        let tag_raw = reader.read_array::<4>("materialbin.standalone.chunk_tag")?;
        let size = reader.read_u32_le("materialbin.standalone.chunk_size")? as usize;
        let data_offset = reader.position();
        let _ = reader.read_bytes(size, "materialbin.standalone.chunk_payload")?;
        chunks.push(MaterialChunkInfo {
            tag: format_fourcc(tag_raw),
            tag_raw,
            version_major,
            version_minor,
            data_offset,
            data_size: size,
            name: None,
        });
    }

    Ok(MaterialSummary {
        container_kind,
        version_major,
        version_minor,
        chunk_count: chunks.len(),
        chunks,
        resource_paths: Vec::new(),
        total_bytes: bytes.len(),
    })
}

/// Parses a `.shaderbin` asset (Microsoft `DXBC`, standalone `SHDR`/`DXIL`, or `'Grub'` bundle).
pub fn parse_shaderbin(bytes: &[u8]) -> Result<ShaderSummary, FormatError> {
    if bytes.len() < 4 {
        return Err(FormatError::Truncated {
            context: "shaderbin.magic",
            offset: 0,
            needed: 4,
            available: bytes.len(),
        });
    }

    let magic = [bytes[0], bytes[1], bytes[2], bytes[3]];
    match magic {
        DXBC_MAGIC => parse_dxbc(bytes),
        SHDR_MAGIC => parse_direct_shader(bytes, ShaderContainerKind::DirectShdr),
        DXIL_MAGIC => parse_direct_shader(bytes, ShaderContainerKind::DirectDxil),
        GRUB_MAGIC_LE | GRUB_MAGIC_BE => parse_grub_shader(bytes),
        _ => Err(FormatError::InvalidMagic {
            format: "shaderbin",
            expected: "b\"DXBC\", b\"SHDR\", b\"DXIL\", b\"burG\", or b\"Grub\"",
            found: magic.to_vec(),
        }),
    }
}

struct DxbcHeaderMeta {
    digest: [u8; 16],
    version_raw: u32,
    has_dxil: bool,
    has_dxbc_bytecode: bool,
}

fn walk_dxbc_chunks<F>(
    bytes: &[u8],
    chunk_budget: Option<&mut usize>,
    mut on_chunk: F,
) -> Result<DxbcHeaderMeta, FormatError>
where
    F: FnMut([u8; 4], usize, usize),
{
    let mut reader = ByteReader::new(bytes);
    let magic = reader.read_array::<4>("shaderbin.dxbc.magic")?;
    if magic != DXBC_MAGIC {
        return Err(FormatError::InvalidMagic {
            format: "dxbc",
            expected: "b\"DXBC\"",
            found: magic.to_vec(),
        });
    }
    let digest = reader.read_array::<16>("shaderbin.dxbc.digest")?;
    let version_raw = reader.read_u32_le("shaderbin.dxbc.version")?;
    let declared_size = reader.read_u32_le("shaderbin.dxbc.declared_size")? as usize;
    let chunk_count = reader.read_u32_le("shaderbin.dxbc.chunk_count")? as usize;

    if declared_size < 32 {
        return Err(FormatError::CorruptArchive {
            context: "shaderbin.dxbc.declared_size",
            detail: format!("DXBC declared size {declared_size} is smaller than 32-byte header"),
        });
    }
    if declared_size > bytes.len() {
        return Err(FormatError::Truncated {
            context: "shaderbin.dxbc.declared_size",
            offset: 0,
            needed: declared_size,
            available: bytes.len(),
        });
    }

    let _ = checked_capacity(
        chunk_count,
        4,
        declared_size - 32,
        MAX_MATERIAL_OR_SHADER_CHUNKS,
        "shaderbin.dxbc.chunk_offsets",
    )?;
    let offset_table_bytes =
        chunk_count
            .checked_mul(4)
            .ok_or_else(|| FormatError::BoundsOverflow {
                context: "shaderbin.dxbc.chunk_offsets",
                detail: format!("DXBC offset table byte length overflow for {chunk_count} chunks"),
            })?;
    let min_chunk_offset =
        32usize
            .checked_add(offset_table_bytes)
            .ok_or_else(|| FormatError::BoundsOverflow {
                context: "shaderbin.dxbc.chunk_offsets",
                detail: "DXBC header + offset table size overflowed usize".to_string(),
            })?;

    if let Some(remaining) = chunk_budget {
        if chunk_count > *remaining {
            return Err(FormatError::BoundsOverflow {
                context: "shaderbin.grub.inner_dxbc_chunks",
                detail: format!(
                    "inner DXBC chunk count {chunk_count} exceeds remaining bundle chunk budget {}",
                    *remaining
                ),
            });
        }
        *remaining -= chunk_count;
    }

    let mut has_dxil = false;
    let mut has_dxbc_bytecode = false;

    for _ in 0..chunk_count {
        let offset = reader.read_u32_le("shaderbin.dxbc.chunk_offset")? as usize;
        if offset < min_chunk_offset {
            return Err(FormatError::CorruptArchive {
                context: "shaderbin.dxbc.chunk_offset",
                detail: format!(
                    "DXBC chunk offset {offset} overlaps header/offset table (minimum {min_chunk_offset})"
                ),
            });
        }
        if offset > declared_size || declared_size - offset < 8 {
            return Err(FormatError::Truncated {
                context: "shaderbin.dxbc.chunk_header",
                offset,
                needed: 8,
                available: declared_size.saturating_sub(offset),
            });
        }
        let header = reader.slice_at(offset, 8, "shaderbin.dxbc.chunk_header")?;
        let tag_raw = [header[0], header[1], header[2], header[3]];
        let size = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        let payload_start = offset
            .checked_add(8)
            .ok_or_else(|| FormatError::BoundsOverflow {
                context: "shaderbin.dxbc.chunk_payload_start",
                detail: format!("chunk offset {offset} + 8 overflowed"),
            })?;
        let payload_end =
            payload_start
                .checked_add(size)
                .ok_or_else(|| FormatError::BoundsOverflow {
                    context: "shaderbin.dxbc.chunk_payload_end",
                    detail: format!("chunk payload {payload_start} + {size} overflowed"),
                })?;
        if payload_end > declared_size {
            return Err(FormatError::Truncated {
                context: "shaderbin.dxbc.chunk_payload",
                offset: payload_start,
                needed: size,
                available: declared_size.saturating_sub(payload_start),
            });
        }
        let _ = reader.slice_at(payload_start, size, "shaderbin.dxbc.chunk_payload")?;

        if tag_raw == *b"DXIL" || tag_raw == *b"ILDB" {
            has_dxil = true;
        }
        if tag_raw == *b"SHDR" || tag_raw == *b"SHEX" {
            has_dxbc_bytecode = true;
        }

        on_chunk(tag_raw, offset, size);
    }

    Ok(DxbcHeaderMeta {
        digest,
        version_raw,
        has_dxil,
        has_dxbc_bytecode,
    })
}

fn parse_dxbc(bytes: &[u8]) -> Result<ShaderSummary, FormatError> {
    let mut chunks = Vec::new();
    let meta = walk_dxbc_chunks(bytes, None, |tag_raw, offset, size| {
        chunks.push(ShaderChunkInfo {
            tag: format_fourcc(tag_raw),
            tag_raw,
            offset,
            size,
        });
    })?;

    let major = meta.version_raw & 0xFFFF;
    let minor = (meta.version_raw >> 16) & 0xFFFF;
    Ok(ShaderSummary {
        container_kind: ShaderContainerKind::Dxbc,
        version: format!("{major}.{minor}"),
        digest_hex: Some(hex_encode(&meta.digest)),
        chunk_count: chunks.len(),
        chunks,
        has_dxil: meta.has_dxil,
        has_dxbc_bytecode: meta.has_dxbc_bytecode,
        total_bytes: bytes.len(),
    })
}

fn scan_dxbc_flags(
    bytes: &[u8],
    remaining_chunk_budget: &mut usize,
) -> Result<(bool, bool), FormatError> {
    let meta = walk_dxbc_chunks(bytes, Some(remaining_chunk_budget), |_, _, _| {})?;
    Ok((meta.has_dxil, meta.has_dxbc_bytecode))
}

fn parse_direct_shader(
    bytes: &[u8],
    kind: ShaderContainerKind,
) -> Result<ShaderSummary, FormatError> {
    let mut reader = ByteReader::new(bytes);
    let tag_raw = reader.read_array::<4>("shaderbin.direct.magic")?;
    let ver_major = reader.read_u16_le("shaderbin.direct.version_major")?;
    let ver_minor = reader.read_u16_le("shaderbin.direct.version_minor")?;
    let payload_size = reader.read_u32_le("shaderbin.direct.payload_size")? as usize;
    let payload_offset = reader.position();
    let _ = reader.read_bytes(payload_size, "shaderbin.direct.payload")?;

    Ok(ShaderSummary {
        container_kind: kind,
        version: format!("{ver_major}.{ver_minor}"),
        digest_hex: None,
        chunk_count: 1,
        chunks: vec![ShaderChunkInfo {
            tag: format_fourcc(tag_raw),
            tag_raw,
            offset: payload_offset,
            size: payload_size,
        }],
        has_dxil: tag_raw == DXIL_MAGIC,
        has_dxbc_bytecode: tag_raw == SHDR_MAGIC,
        total_bytes: bytes.len(),
    })
}

fn parse_grub_shader(bytes: &[u8]) -> Result<ShaderSummary, FormatError> {
    let bundle = GrubBundle::parse(bytes)?;
    let mut chunks = Vec::with_capacity(bundle.blobs.len());
    let mut has_dxil = false;
    let mut has_dxbc_bytecode = false;
    let mut seen_dxbc_offsets: HashSet<usize> = HashSet::new();
    let mut remaining_dxbc_chunks =
        (bytes.len() / 8).clamp(MAX_MATERIAL_OR_SHADER_CHUNKS, MAX_GRUB_INNER_DXBC_CHUNKS);

    for blob in &bundle.blobs {
        if blob.tag == *b"DXIL" || blob.tag == *b"ILDB" {
            has_dxil = true;
        }
        if blob.tag == *b"SHDR" || blob.tag == *b"SHEX" {
            has_dxbc_bytecode = true;
        }
        if !(has_dxil && has_dxbc_bytecode)
            && blob.data.starts_with(&DXBC_MAGIC)
            && !seen_dxbc_offsets.contains(&blob.data_offset)
        {
            if let Some(sz_bytes) = blob.data.get(24..28) {
                let declared_size =
                    u32::from_le_bytes([sz_bytes[0], sz_bytes[1], sz_bytes[2], sz_bytes[3]])
                        as usize;
                if declared_size < 32 {
                    seen_dxbc_offsets.insert(blob.data_offset);
                } else if declared_size <= blob.data.len() {
                    seen_dxbc_offsets.insert(blob.data_offset);
                    match scan_dxbc_flags(blob.data, &mut remaining_dxbc_chunks) {
                        Ok((dxil, dxbc)) => {
                            has_dxil |= dxil;
                            has_dxbc_bytecode |= dxbc;
                        }
                        Err(
                            err @ FormatError::BoundsOverflow {
                                context: "shaderbin.grub.inner_dxbc_chunks",
                                ..
                            },
                        ) => return Err(err),
                        Err(_) => {}
                    }
                }
            }
        }
        chunks.push(ShaderChunkInfo {
            tag: format_fourcc(blob.tag),
            tag_raw: blob.tag,
            offset: blob.data_offset,
            size: blob.data.len(),
        });
    }

    Ok(ShaderSummary {
        container_kind: ShaderContainerKind::GrubBundle,
        version: format!(
            "{}.{}",
            bundle.header.version_major, bundle.header.version_minor
        ),
        digest_hex: None,
        chunk_count: chunks.len(),
        chunks,
        has_dxil,
        has_dxbc_bytecode,
        total_bytes: bytes.len(),
    })
}

/// Builds a `'Grub'` `.materialbin` fixture containing the provided `(tag, name, payload)` chunks.
pub fn encode_materialbin_grub(
    chunks: &[([u8; 4], Option<&str>, &[u8])],
) -> Result<Vec<u8>, FormatError> {
    let mut builder = GrubBundleBuilder::new_v1_1(Endianness::Little);
    for &(tag, name, payload) in chunks {
        if let Some(n) = name {
            builder.add_blob(tag, 1, 0, payload.to_vec(), &[(*b"Name", 0, n.as_bytes())]);
        } else {
            builder.add_blob(tag, 1, 0, payload.to_vec(), &[]);
        }
    }
    builder.build()
}

/// Builds a standalone `MATL` material container buffer.
pub fn encode_standalone_material(
    version_major: u16,
    version_minor: u16,
    chunks: &[([u8; 4], &[u8])],
) -> Result<Vec<u8>, FormatError> {
    let chunk_count = u32::try_from(chunks.len()).map_err(|_| FormatError::BoundsOverflow {
        context: "materialbin.encode_standalone",
        detail: "chunk count exceeds u32::MAX".to_string(),
    })?;
    let mut out = Vec::new();
    out.extend_from_slice(&MATL_MAGIC);
    out.extend_from_slice(&version_major.to_le_bytes());
    out.extend_from_slice(&version_minor.to_le_bytes());
    out.extend_from_slice(&chunk_count.to_le_bytes());
    for &(tag, payload) in chunks {
        let len = u32::try_from(payload.len()).map_err(|_| FormatError::BoundsOverflow {
            context: "materialbin.encode_standalone.chunk",
            detail: "chunk payload exceeds u32::MAX".to_string(),
        })?;
        out.extend_from_slice(&tag);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(payload);
    }
    Ok(out)
}

/// Builds a valid Microsoft `DXBC` shader container from `(4CC, payload)` chunk pairs.
pub fn encode_dxbc_container(chunks: &[([u8; 4], &[u8])]) -> Result<Vec<u8>, FormatError> {
    let chunk_count = u32::try_from(chunks.len()).map_err(|_| FormatError::BoundsOverflow {
        context: "shaderbin.encode_dxbc",
        detail: "chunk count exceeds u32::MAX".to_string(),
    })?;
    let header_and_offsets = 32usize + chunks.len() * 4;
    let mut offsets = Vec::with_capacity(chunks.len());
    let mut cur = header_and_offsets;
    for &(_, payload) in chunks {
        offsets.push(u32::try_from(cur).map_err(|_| FormatError::BoundsOverflow {
            context: "shaderbin.encode_dxbc.offset",
            detail: "chunk offset exceeds u32::MAX".to_string(),
        })?);
        cur = cur
            .checked_add(8)
            .and_then(|v| v.checked_add(payload.len()))
            .ok_or_else(|| FormatError::BoundsOverflow {
                context: "shaderbin.encode_dxbc.total_size",
                detail: "DXBC total size overflow".to_string(),
            })?;
    }
    let total_size = u32::try_from(cur).map_err(|_| FormatError::BoundsOverflow {
        context: "shaderbin.encode_dxbc.total_size",
        detail: "DXBC total size exceeds u32::MAX".to_string(),
    })?;

    let mut out = Vec::with_capacity(cur);
    out.extend_from_slice(&DXBC_MAGIC);
    // Deterministic placeholder 16-byte digest (zeroed for clean synthetic fixtures)
    out.extend_from_slice(&[0u8; 16]);
    out.extend_from_slice(&1u32.to_le_bytes()); // version 1.0
    out.extend_from_slice(&total_size.to_le_bytes());
    out.extend_from_slice(&chunk_count.to_le_bytes());
    for off in offsets {
        out.extend_from_slice(&off.to_le_bytes());
    }
    for &(tag, payload) in chunks {
        let len = u32::try_from(payload.len()).map_err(|_| FormatError::BoundsOverflow {
            context: "shaderbin.encode_dxbc.chunk_size",
            detail: "chunk payload exceeds u32::MAX".to_string(),
        })?;
        out.extend_from_slice(&tag);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(payload);
    }
    Ok(out)
}

/// Builds a standalone `SHDR` or `DXIL` direct shader buffer.
pub fn encode_direct_shader(
    magic: [u8; 4],
    version_major: u16,
    version_minor: u16,
    payload: &[u8],
) -> Result<Vec<u8>, FormatError> {
    if magic != SHDR_MAGIC && magic != DXIL_MAGIC {
        return Err(FormatError::InvalidMagic {
            format: "shaderbin",
            expected: "b\"SHDR\" or b\"DXIL\"",
            found: magic.to_vec(),
        });
    }
    let len = u32::try_from(payload.len()).map_err(|_| FormatError::BoundsOverflow {
        context: "shaderbin.encode_direct",
        detail: "payload exceeds u32::MAX".to_string(),
    })?;
    let mut out = Vec::with_capacity(12 + payload.len());
    out.extend_from_slice(&magic);
    out.extend_from_slice(&version_major.to_le_bytes());
    out.extend_from_slice(&version_minor.to_le_bytes());
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}
