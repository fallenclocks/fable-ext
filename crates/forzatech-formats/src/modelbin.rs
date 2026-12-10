//! Version-tolerant ForzaTech `'Grub'` bundle walker and `.modelbin` parser/builder.
//!
//! ForzaTech PC bundles store 4CC tags in little-endian multi-char integer order
//! (`0x47727562` on disk as `b"burG"`, `'Modl'` as `b"ldoM"`, etc.). This module also
//! accepts big-endian `'Grub'` (`b"Grub"`) bundles transparently via [`Endianness`].

use serde::{Deserialize, Serialize};

use crate::error::FormatError;
use crate::reader::{checked_capacity, format_fourcc, ByteReader, Endianness};

/// `'Grub'` 4CC magic integer (`0x47727562`).
pub const GRUB_MAGIC_U32: u32 = 0x4772_7562;

/// Little-endian `'Grub'` magic bytes on disk (`b"burG"`).
pub const GRUB_MAGIC_LE: [u8; 4] = *b"burG";

/// Big-endian `'Grub'` magic bytes on disk (`b"Grub"`).
pub const GRUB_MAGIC_BE: [u8; 4] = *b"Grub";

/// Maximum number of blobs accepted in a single `'Grub'` bundle (OOM guard).
pub const MAX_GRUB_BLOBS: usize = 65_536;

/// Maximum number of metadata entries accepted per `'Grub'` blob.
pub const MAX_GRUB_METADATA_PER_BLOB: usize = 1_024;

/// Maximum total metadata entries accepted across an entire `'Grub'` bundle (OOM guard).
pub const MAX_GRUB_TOTAL_METADATA: usize = 65_536;

/// Maximum cumulative metadata payload bytes accepted across an entire `'Grub'` bundle (OOM guard).
pub const MAX_GRUB_TOTAL_METADATA_BYTES: usize = 32 * 1024 * 1024;

/// Known `.modelbin` / `'Grub'` blob 4CC tags, with fallback for unknown tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelBinTag {
    /// Root model header (`Modl`).
    Modl,
    /// Skeleton hierarchy (`Skel`).
    Skel,
    /// Morph targets (`Mrph`).
    Mrph,
    /// Skinning weights (`Skin`).
    Skin,
    /// Mesh draw call metadata (`Mesh`).
    Mesh,
    /// Vertex layout (`VLay`).
    VLay,
    /// Vertex buffer (`VerB`).
    VerB,
    /// Index buffer (`IndB`).
    IndB,
    /// Material instance reference (`MatI`).
    MatI,
    /// Model buffer (`MBuf`).
    MBuf,
    /// Any unrecognized 4CC tag preserved verbatim.
    Unknown([u8; 4]),
}

impl ModelBinTag {
    /// Maps a canonical big-endian 4CC byte sequence (e.g. `*b"Modl"`) to [`ModelBinTag`].
    pub fn from_fourcc(tag: [u8; 4]) -> Self {
        match &tag {
            b"Modl" => Self::Modl,
            b"Skel" => Self::Skel,
            b"Mrph" => Self::Mrph,
            b"Skin" => Self::Skin,
            b"Mesh" => Self::Mesh,
            b"VLay" => Self::VLay,
            b"VerB" => Self::VerB,
            b"IndB" => Self::IndB,
            b"MatI" => Self::MatI,
            b"MBuf" => Self::MBuf,
            _ => Self::Unknown(tag),
        }
    }

    /// Returns the raw 4-byte canonical 4CC representation.
    pub fn to_fourcc(self) -> [u8; 4] {
        match self {
            Self::Modl => *b"Modl",
            Self::Skel => *b"Skel",
            Self::Mrph => *b"Mrph",
            Self::Skin => *b"Skin",
            Self::Mesh => *b"Mesh",
            Self::VLay => *b"VLay",
            Self::VerB => *b"VerB",
            Self::IndB => *b"IndB",
            Self::MatI => *b"MatI",
            Self::MBuf => *b"MBuf",
            Self::Unknown(raw) => raw,
        }
    }

    /// Returns `true` if this tag is [`ModelBinTag::Unknown`].
    pub fn is_unknown(self) -> bool {
        matches!(self, Self::Unknown(_))
    }
}

/// Parsed `'Grub'` bundle header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelBinHeader {
    /// Detected byte order (`Little` for `b"burG"`, `Big` for `b"Grub"`).
    pub endian: Endianness,
    /// Bundle major version number.
    pub version_major: u8,
    /// Bundle minor version number.
    pub version_minor: u8,
    /// Declared header+table size in bytes (`0` for v1.0 headers).
    pub header_size: u32,
    /// Declared total bundle size in bytes (`0` for v1.0 headers or when omitted).
    pub total_size: u32,
    /// Number of blob entries recorded in the bundle table.
    pub blob_count: u32,
    /// `true` for known ForzaTech v1.0/v1.1 bundle versions; `false` for bumped future versions.
    pub known_version: bool,
}

/// Summary of a single blob chunk inside a `.modelbin` / `'Grub'` bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelBinChunk {
    /// Zero-based index in the bundle blob table.
    pub index: usize,
    /// Classified 4CC tag.
    pub tag: ModelBinTag,
    /// Human-readable 4CC label (ASCII or hex).
    pub tag_str: String,
    /// Blob major version byte.
    pub version_major: u8,
    /// Blob minor version byte.
    pub version_minor: u8,
    /// Byte offset of blob payload relative to start of file.
    pub data_offset: usize,
    /// Byte length of blob payload.
    pub data_size: usize,
    /// Number of metadata entries attached to this blob.
    pub metadata_count: usize,
    /// Human-readable 4CC tags of all attached metadata entries.
    pub metadata_tags: Vec<String>,
    /// Optional decoded `"Name"` metadata string when present and valid UTF-8.
    pub name: Option<String>,
}

/// Complete parsed summary of a `.modelbin` `'Grub'` bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelBinSummary {
    /// Parsed bundle header.
    pub header: ModelBinHeader,
    /// Ordered list of blob chunks in the bundle.
    pub chunks: Vec<ModelBinChunk>,
    /// Count of blobs whose 4CC tag was unrecognized ([`ModelBinTag::Unknown`]).
    pub unknown_tag_count: usize,
    /// Total byte length of the inspected input buffer.
    pub total_bytes: usize,
}

/// Zero-copy view of a single metadata entry inside a `'Grub'` blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrubMetadata<'a> {
    /// Canonical 4CC metadata tag (e.g. `*b"Name"`, `*b"TXCH"`).
    pub tag: [u8; 4],
    /// 4-bit metadata version field (`flags & 0x0F`).
    pub version: u8,
    /// Zero-copy slice of the metadata payload bytes.
    pub data: &'a [u8],
}

/// Zero-copy view of a single blob inside a `'Grub'` bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrubBlob<'a> {
    /// Zero-based blob index.
    pub index: usize,
    /// Canonical 4CC blob tag (e.g. `*b"Modl"`, `*b"TXCB"`).
    pub tag: [u8; 4],
    /// Blob major version byte.
    pub version_major: u8,
    /// Blob minor version byte.
    pub version_minor: u8,
    /// Byte offset of `data` inside the bundle buffer.
    pub data_offset: usize,
    /// Secondary data size field from the 24-byte blob header.
    pub data_size_secondary: u32,
    /// Zero-copy slice of the blob payload bytes.
    pub data: &'a [u8],
    /// Metadata entries attached to this blob.
    pub metadata: Vec<GrubMetadata<'a>>,
}

/// Returns a zero-copy UTF-8 view of `data` truncated at the first NUL byte, if valid UTF-8.
pub(crate) fn trim_nul_utf8(data: &[u8]) -> Option<&str> {
    let trimmed = match data.iter().position(|&b| b == 0) {
        Some(nul) => &data[..nul],
        None => data,
    };
    std::str::from_utf8(trimmed).ok()
}

impl<'a> GrubBlob<'a> {
    /// Finds the first attached metadata entry matching canonical 4CC `tag`.
    pub fn find_metadata(&self, tag: [u8; 4]) -> Option<&GrubMetadata<'a>> {
        self.metadata.iter().find(|m| m.tag == tag)
    }

    /// Returns a zero-copy UTF-8 `"Name"` metadata string slice if present.
    pub fn name_str(&self) -> Option<&'a str> {
        let meta = self.find_metadata(*b"Name")?;
        trim_nul_utf8(meta.data)
    }

    /// Returns the decoded UTF-8 `"Name"` metadata string if present.
    pub fn name_utf8(&self) -> Option<String> {
        self.name_str().map(ToOwned::to_owned)
    }
}

/// Zero-copy parsed `'Grub'` bundle shared by `.modelbin`, `.swatchbin`, `.materialbin`, and `.shaderbin`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrubBundle<'a> {
    /// Parsed bundle header.
    pub header: ModelBinHeader,
    /// Ordered blobs in the bundle.
    pub blobs: Vec<GrubBlob<'a>>,
    /// Total byte length of the inspected input.
    pub total_bytes: usize,
}

impl<'a> GrubBundle<'a> {
    /// Parses a `'Grub'` bundle from an immutable byte slice with strict bounds validation.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, FormatError> {
        let mut reader = ByteReader::new(bytes);
        let magic = reader.read_array::<4>("grub.magic")?;
        let endian = match magic {
            GRUB_MAGIC_LE => Endianness::Little,
            GRUB_MAGIC_BE => Endianness::Big,
            _ => {
                return Err(FormatError::InvalidMagic {
                    format: "grub",
                    expected: "b\"burG\" (LE) or b\"Grub\" (BE)",
                    found: magic.to_vec(),
                });
            }
        };

        let version_major = reader.read_u8("grub.version_major")?;
        let version_minor = reader.read_u8("grub.version_minor")?;
        if version_major == 0 {
            return Err(FormatError::UnsupportedVersion {
                format: "grub",
                version: format!("{version_major}.{version_minor}"),
            });
        }

        let (header_size, total_size, blob_count) = if version_major == 1 && version_minor == 0 {
            let blob_count = u32::from(reader.read_u16(endian, "grub.v1_0.blob_count")?);
            reader.skip(8, "grub.v1_0.reserved")?;
            (0u32, 0u32, blob_count)
        } else {
            let _reserved = reader.read_u16(endian, "grub.v1_1.reserved")?;
            let header_size = reader.read_u32(endian, "grub.v1_1.header_size")?;
            let total_size = reader.read_u32(endian, "grub.v1_1.total_size")?;
            let blob_count = reader.read_u32(endian, "grub.v1_1.blob_count")?;
            if header_size != 0 && (header_size as usize) > bytes.len() {
                return Err(FormatError::Truncated {
                    context: "grub.v1_1.header_size",
                    offset: 0,
                    needed: header_size as usize,
                    available: bytes.len(),
                });
            }
            if total_size != 0 && (total_size as usize) > bytes.len() {
                return Err(FormatError::Truncated {
                    context: "grub.v1_1.total_size",
                    offset: 0,
                    needed: total_size as usize,
                    available: bytes.len(),
                });
            }
            (header_size, total_size, blob_count)
        };

        let known_version = version_major == 1 && version_minor <= 1;
        let blob_count_usize =
            usize::try_from(blob_count).map_err(|_| FormatError::BoundsOverflow {
                context: "grub.blob_count",
                detail: format!("blob_count {blob_count} does not fit in usize"),
            })?;
        let cap = checked_capacity(
            blob_count_usize,
            24,
            reader.remaining(),
            MAX_GRUB_BLOBS,
            "grub.blobs",
        )?;

        let max_total_metadata = (bytes.len() / 4).clamp(64, MAX_GRUB_TOTAL_METADATA);
        let max_total_metadata_bytes = bytes
            .len()
            .saturating_mul(4)
            .clamp(16 * 1024, MAX_GRUB_TOTAL_METADATA_BYTES);
        let mut total_metadata = 0usize;
        let mut total_metadata_bytes = 0usize;
        let mut blobs = Vec::with_capacity(cap);
        for index in 0..blob_count_usize {
            let tag_u32 = reader.read_u32(endian, "grub.blob.tag")?;
            let tag = tag_u32.to_be_bytes();
            let ver_major = reader.read_u8("grub.blob.ver_major")?;
            let ver_minor = reader.read_u8("grub.blob.ver_minor")?;
            let metadata_count = usize::from(reader.read_u16(endian, "grub.blob.metadata_count")?);
            let metadata_offset = reader.read_u32(endian, "grub.blob.metadata_offset")? as usize;
            let data_offset = reader.read_u32(endian, "grub.blob.data_offset")? as usize;
            let data_size = reader.read_u32(endian, "grub.blob.data_size")? as usize;
            let data_size_secondary = reader.read_u32(endian, "grub.blob.data_size_secondary")?;

            let data = reader.slice_at(data_offset, data_size, "grub.blob.data")?;

            let mut metadata = Vec::new();
            if metadata_count > 0 {
                if metadata_count > MAX_GRUB_METADATA_PER_BLOB {
                    return Err(FormatError::BoundsOverflow {
                        context: "grub.blob.metadata_count",
                        detail: format!(
                            "metadata count {metadata_count} exceeds cap {MAX_GRUB_METADATA_PER_BLOB}"
                        ),
                    });
                }
                total_metadata = total_metadata.checked_add(metadata_count).ok_or_else(|| {
                    FormatError::BoundsOverflow {
                        context: "grub.total_metadata",
                        detail: "total bundle metadata count overflowed usize".to_string(),
                    }
                })?;
                if total_metadata > max_total_metadata {
                    return Err(FormatError::BoundsOverflow {
                        context: "grub.total_metadata",
                        detail: format!(
                            "total bundle metadata entries {total_metadata} exceeds safety cap {max_total_metadata}"
                        ),
                    });
                }
                let table_bytes =
                    metadata_count
                        .checked_mul(8)
                        .ok_or_else(|| FormatError::BoundsOverflow {
                            context: "grub.metadata_table",
                            detail: format!("metadata table byte length overflow for {metadata_count} entries"),
                        })?;
                // Validate the entire metadata header table lies within the file.
                let _ = reader.slice_at(metadata_offset, table_bytes, "grub.metadata_table")?;

                metadata.reserve(metadata_count.min(256));
                for meta_idx in 0..metadata_count {
                    let entry_pos = metadata_offset
                        .checked_add(meta_idx * 8)
                        .ok_or_else(|| FormatError::BoundsOverflow {
                            context: "grub.metadata_entry",
                            detail: "metadata entry offset overflow".to_string(),
                        })?;
                    let mut mreader = ByteReader::new(bytes);
                    mreader.set_position(entry_pos, "grub.metadata_entry")?;
                    let meta_tag = mreader.read_u32(endian, "grub.metadata.tag")?.to_be_bytes();
                    let flags = mreader.read_u16(endian, "grub.metadata.flags")?;
                    let rel_offset = usize::from(mreader.read_u16(endian, "grub.metadata.offset")?);

                    let meta_size = usize::from(flags >> 4);
                    let meta_version = (flags & 0x0F) as u8;
                    let payload_start =
                        entry_pos
                            .checked_add(rel_offset)
                            .ok_or_else(|| FormatError::BoundsOverflow {
                                context: "grub.metadata.payload_offset",
                                detail: format!(
                                    "entry offset {entry_pos} + rel_offset {rel_offset} overflowed"
                                ),
                            })?;
                    let payload =
                        reader.slice_at(payload_start, meta_size, "grub.metadata.payload")?;
                    total_metadata_bytes =
                        total_metadata_bytes.checked_add(meta_size).ok_or_else(|| {
                            FormatError::BoundsOverflow {
                                context: "grub.total_metadata_bytes",
                                detail: "total bundle metadata payload bytes overflowed usize"
                                    .to_string(),
                            }
                        })?;
                    if total_metadata_bytes > max_total_metadata_bytes {
                        return Err(FormatError::BoundsOverflow {
                            context: "grub.total_metadata_bytes",
                            detail: format!(
                                "total bundle metadata payload bytes {total_metadata_bytes} exceeds safety cap {max_total_metadata_bytes}"
                            ),
                        });
                    }
                    metadata.push(GrubMetadata {
                        tag: meta_tag,
                        version: meta_version,
                        data: payload,
                    });
                }
            }

            blobs.push(GrubBlob {
                index,
                tag,
                version_major: ver_major,
                version_minor: ver_minor,
                data_offset,
                data_size_secondary,
                data,
                metadata,
            });
        }

        Ok(Self {
            header: ModelBinHeader {
                endian,
                version_major,
                version_minor,
                header_size,
                total_size,
                blob_count,
                known_version,
            },
            blobs,
            total_bytes: bytes.len(),
        })
    }

    /// Converts this `'Grub'` bundle into a serializable [`ModelBinSummary`].
    pub fn to_modelbin_summary(&self) -> ModelBinSummary {
        let mut unknown_tag_count = 0usize;
        let mut chunks = Vec::with_capacity(self.blobs.len());

        for blob in &self.blobs {
            let tag = ModelBinTag::from_fourcc(blob.tag);
            if tag.is_unknown() {
                unknown_tag_count += 1;
            }
            let metadata_tags = blob
                .metadata
                .iter()
                .map(|m| format_fourcc(m.tag))
                .collect();
            chunks.push(ModelBinChunk {
                index: blob.index,
                tag,
                tag_str: format_fourcc(blob.tag),
                version_major: blob.version_major,
                version_minor: blob.version_minor,
                data_offset: blob.data_offset,
                data_size: blob.data.len(),
                metadata_count: blob.metadata.len(),
                metadata_tags,
                name: blob.name_utf8(),
            });
        }

        ModelBinSummary {
            header: self.header.clone(),
            chunks,
            unknown_tag_count,
            total_bytes: self.total_bytes,
        }
    }
}

/// Parses a `.modelbin` `'Grub'` bundle into a [`ModelBinSummary`].
pub fn parse_modelbin(bytes: &[u8]) -> Result<ModelBinSummary, FormatError> {
    Ok(GrubBundle::parse(bytes)?.to_modelbin_summary())
}

/// Fast bounded zero-allocation peek of up to 64 blob 4CC tags in a `'Grub'` buffer for format detection.
pub(crate) fn peek_grub_tags(bytes: &[u8]) -> Option<([[u8; 4]; 64], usize)> {
    if bytes.len() < 16 {
        return None;
    }
    let endian = match [bytes[0], bytes[1], bytes[2], bytes[3]] {
        GRUB_MAGIC_LE => Endianness::Little,
        GRUB_MAGIC_BE => Endianness::Big,
        _ => return None,
    };
    let ver_major = bytes[4];
    let ver_minor = bytes[5];
    if ver_major == 0 {
        return None;
    }
    let (table_start, blob_count) = if ver_major == 1 && ver_minor == 0 {
        let cnt = match endian {
            Endianness::Little => u16::from_le_bytes([bytes[6], bytes[7]]),
            Endianness::Big => u16::from_be_bytes([bytes[6], bytes[7]]),
        };
        (16usize, usize::from(cnt))
    } else {
        if bytes.len() < 20 {
            return None;
        }
        let cnt = match endian {
            Endianness::Little => u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
            Endianness::Big => u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
        };
        (20usize, cnt as usize)
    };

    let inspect_count = blob_count.min(64);
    let mut tags = [[0u8; 4]; 64];
    let mut count = 0usize;
    for idx in 0..inspect_count {
        let Some(off) = idx.checked_mul(24).and_then(|d| table_start.checked_add(d)) else {
            break;
        };
        let Some(slice) = bytes.get(off..off + 4) else {
            break;
        };
        let raw_u32 = match endian {
            Endianness::Little => u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]),
            Endianness::Big => u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]),
        };
        tags[count] = raw_u32.to_be_bytes();
        count += 1;
    }
    Some((tags, count))
}

#[derive(Debug, Clone)]
struct BuilderMetadata {
    tag: [u8; 4],
    version: u8,
    data: Vec<u8>,
}

#[derive(Debug, Clone)]
struct BuilderBlob {
    tag: [u8; 4],
    version_major: u8,
    version_minor: u8,
    data: Vec<u8>,
    metadata: Vec<BuilderMetadata>,
}

/// Deterministic builder for valid ForzaTech `'Grub'` bundles (v1.0, v1.1, or custom versions).
#[derive(Debug, Clone)]
pub struct GrubBundleBuilder {
    endian: Endianness,
    version_major: u8,
    version_minor: u8,
    blobs: Vec<BuilderBlob>,
}

impl GrubBundleBuilder {
    /// Starts a new `'Grub'` v1.0 bundle builder (`u16` blob count).
    pub fn new_v1_0(endian: Endianness) -> Self {
        Self::new_version(endian, 1, 0)
    }

    /// Starts a new `'Grub'` v1.1 bundle builder (`u32` blob count + size fields).
    pub fn new_v1_1(endian: Endianness) -> Self {
        Self::new_version(endian, 1, 1)
    }

    /// Starts a `'Grub'` bundle builder with arbitrary version numbers (e.g. `1.4` or `2.0`).
    pub fn new_version(endian: Endianness, version_major: u8, version_minor: u8) -> Self {
        Self {
            endian,
            version_major,
            version_minor,
            blobs: Vec::new(),
        }
    }

    /// Appends a blob with optional attached metadata entries `(tag, version, payload)`.
    pub fn add_blob(
        &mut self,
        tag: [u8; 4],
        version_major: u8,
        version_minor: u8,
        data: Vec<u8>,
        metadata: &[([u8; 4], u8, &[u8])],
    ) -> &mut Self {
        let meta = metadata
            .iter()
            .map(|&(mtag, mver, mdata)| BuilderMetadata {
                tag: mtag,
                version: mver,
                data: mdata.to_vec(),
            })
            .collect();
        self.blobs.push(BuilderBlob {
            tag,
            version_major,
            version_minor,
            data,
            metadata: meta,
        });
        self
    }

    /// Serializes the bundle into a deterministic byte vector.
    pub fn build(&self) -> Result<Vec<u8>, FormatError> {
        if self.version_major == 0 {
            return Err(FormatError::UnsupportedVersion {
                format: "grub",
                version: format!("{}.{}", self.version_major, self.version_minor),
            });
        }
        let is_v1_0 = self.version_major == 1 && self.version_minor == 0;
        if is_v1_0 && self.blobs.len() > usize::from(u16::MAX) {
            return Err(FormatError::BoundsOverflow {
                context: "grub.builder.v1_0",
                detail: "blob count exceeds u16::MAX for v1.0 header".to_string(),
            });
        }

        let header_len = if is_v1_0 { 16usize } else { 20usize };
        let blob_table_len =
            self.blobs
                .len()
                .checked_mul(24)
                .ok_or_else(|| FormatError::BoundsOverflow {
                    context: "grub.builder.blob_table",
                    detail: "blob table size overflow".to_string(),
                })?;

        // Layout:
        // [Header] [Blob Table] [Per-blob Metadata Header Tables + Metadata Payloads] [Blob Payloads]
        let mut cursor = header_len + blob_table_len;
        let mut meta_table_offsets = Vec::with_capacity(self.blobs.len());
        let mut meta_section = Vec::new();

        for blob in &self.blobs {
            if blob.metadata.len() > usize::from(u16::MAX) {
                return Err(FormatError::BoundsOverflow {
                    context: "grub.builder.metadata",
                    detail: "metadata count exceeds u16::MAX".to_string(),
                });
            }
            if blob.metadata.is_empty() {
                meta_table_offsets.push(0u32);
                continue;
            }
            let table_base = cursor;
            meta_table_offsets.push(u32::try_from(table_base).map_err(|_| {
                FormatError::BoundsOverflow {
                    context: "grub.builder.metadata_offset",
                    detail: "metadata table offset exceeds u32::MAX".to_string(),
                }
            })?);

            let mtable_len = blob.metadata.len() * 8;
            let mut payload_rel = mtable_len;
            let mut payloads = Vec::new();

            for (idx, meta) in blob.metadata.iter().enumerate() {
                if meta.data.len() > 0x0FFF {
                    return Err(FormatError::BoundsOverflow {
                        context: "grub.builder.metadata_size",
                        detail: format!(
                            "metadata payload length {} exceeds 12-bit max 4095",
                            meta.data.len()
                        ),
                    });
                }
                if meta.version > 0x0F {
                    return Err(FormatError::BoundsOverflow {
                        context: "grub.builder.metadata_version",
                        detail: format!("metadata version {} exceeds 4-bit max 15", meta.version),
                    });
                }
                let entry_offset_in_table = idx * 8;
                let rel_offset = payload_rel - entry_offset_in_table;
                let rel_u16 =
                    u16::try_from(rel_offset).map_err(|_| FormatError::BoundsOverflow {
                        context: "grub.builder.metadata_rel_offset",
                        detail: "metadata relative offset exceeds u16::MAX".to_string(),
                    })?;
                let flags = ((meta.data.len() as u16) << 4) | u16::from(meta.version & 0x0F);

                write_u32(&mut meta_section, u32::from_be_bytes(meta.tag), self.endian);
                write_u16(&mut meta_section, flags, self.endian);
                write_u16(&mut meta_section, rel_u16, self.endian);

                payloads.extend_from_slice(&meta.data);
                payload_rel += meta.data.len();
            }

            meta_section.extend_from_slice(&payloads);
            cursor += mtable_len + payloads.len();
        }

        let header_size = u32::try_from(cursor).map_err(|_| FormatError::BoundsOverflow {
            context: "grub.builder.header_size",
            detail: "header size exceeds u32::MAX".to_string(),
        })?;

        let mut data_offsets = Vec::with_capacity(self.blobs.len());
        let mut blob_data_section = Vec::new();
        for blob in &self.blobs {
            let off = u32::try_from(cursor).map_err(|_| FormatError::BoundsOverflow {
                context: "grub.builder.data_offset",
                detail: "blob data offset exceeds u32::MAX".to_string(),
            })?;
            let _ = u32::try_from(blob.data.len()).map_err(|_| FormatError::BoundsOverflow {
                context: "grub.builder.data_size",
                detail: "blob data size exceeds u32::MAX".to_string(),
            })?;
            data_offsets.push(off);
            blob_data_section.extend_from_slice(&blob.data);
            cursor += blob.data.len();
        }

        let total_size = u32::try_from(cursor).map_err(|_| FormatError::BoundsOverflow {
            context: "grub.builder.total_size",
            detail: "total bundle size exceeds u32::MAX".to_string(),
        })?;

        let mut out = Vec::with_capacity(cursor);
        write_u32(&mut out, GRUB_MAGIC_U32, self.endian);
        out.push(self.version_major);
        out.push(self.version_minor);

        if is_v1_0 {
            write_u16(&mut out, self.blobs.len() as u16, self.endian);
            out.extend_from_slice(&[0u8; 8]);
        } else {
            write_u16(&mut out, 0u16, self.endian);
            write_u32(&mut out, header_size, self.endian);
            write_u32(&mut out, total_size, self.endian);
            write_u32(&mut out, self.blobs.len() as u32, self.endian);
        }

        for (idx, blob) in self.blobs.iter().enumerate() {
            write_u32(&mut out, u32::from_be_bytes(blob.tag), self.endian);
            out.push(blob.version_major);
            out.push(blob.version_minor);
            write_u16(&mut out, blob.metadata.len() as u16, self.endian);
            write_u32(&mut out, meta_table_offsets[idx], self.endian);
            write_u32(&mut out, data_offsets[idx], self.endian);
            write_u32(&mut out, blob.data.len() as u32, self.endian);
            write_u32(&mut out, blob.data.len() as u32, self.endian);
        }

        out.extend_from_slice(&meta_section);
        out.extend_from_slice(&blob_data_section);
        Ok(out)
    }
}

fn write_u16(buf: &mut Vec<u8>, value: u16, endian: Endianness) {
    match endian {
        Endianness::Little => buf.extend_from_slice(&value.to_le_bytes()),
        Endianness::Big => buf.extend_from_slice(&value.to_be_bytes()),
    }
}

fn write_u32(buf: &mut Vec<u8>, value: u32, endian: Endianness) {
    match endian {
        Endianness::Little => buf.extend_from_slice(&value.to_le_bytes()),
        Endianness::Big => buf.extend_from_slice(&value.to_be_bytes()),
    }
}
