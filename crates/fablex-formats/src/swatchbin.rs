//! ForzaTech `.swatchbin` / `.pb` texture container and `TXCB` / `TXCH` metadata parser.

use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom};

use serde::{Deserialize, Serialize};

use crate::dds::expected_texture_payload_bytes;
use crate::error::FormatError;
use crate::modelbin::{
    GrubBundle, GrubBundleBuilder, GRUB_MAGIC_BE, GRUB_MAGIC_LE, MAX_GRUB_BLOBS,
    MAX_GRUB_METADATA_PER_BLOB, MAX_GRUB_TOTAL_METADATA, MAX_GRUB_TOTAL_METADATA_BYTES,
};
use crate::reader::{checked_capacity, format_guid, ByteReader, Endianness};

/// Maximum number of linked parameter nodes walked in a PC `TXCH` header (cycle / DoS guard).
/// There is one for the encoding and one for each slice.
pub const MAX_TXCH_PARAM_NODES: usize = 4096;

/// Maximum texture width or height accepted by header sanity validation.
pub const MAX_TEXTURE_DIMENSION: u32 = 65_536;

/// Direct `TXCB` header magic (`b"TXCB"`).
pub const TXCB_MAGIC: [u8; 4] = *b"TXCB";

/// Little-endian reversed `TXCB` magic (`b"BCXT"`).
pub const TXCB_MAGIC_LE: [u8; 4] = *b"BCXT";

/// Direct `TXCH` wrapper magic (`b"TXCH"`).
pub const TXCH_MAGIC: [u8; 4] = *b"TXCH";

/// Little-endian reversed `TXCH` wrapper magic (`b"HCXT"`).
pub const TXCH_MAGIC_LE: [u8; 4] = *b"HCXT";

/// Microsoft `DXGI_FORMAT` values commonly found in ForzaTech `.swatchbin` / `.pb` assets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DxgiFormat {
    /// `DXGI_FORMAT_R32G32B32A32_FLOAT` (`2`).
    R32G32B32A32Float,
    /// `DXGI_FORMAT_R16G16B16A16_FLOAT` (`10`).
    R16G16B16A16Float,
    /// `DXGI_FORMAT_R16G16B16A16_UNORM` (`11`).
    R16G16B16A16Unorm,
    /// `DXGI_FORMAT_R10G10B10A2_UNORM` (`24`).
    R10G10B10A2Unorm,
    /// `DXGI_FORMAT_R8G8B8A8_UNORM` (`28`).
    R8G8B8A8Unorm,
    /// `DXGI_FORMAT_R8G8B8A8_UNORM_SRGB` (`29`).
    R8G8B8A8UnormSrgb,
    /// `DXGI_FORMAT_R8_UNORM` (`61`).
    R8Unorm,
    /// `DXGI_FORMAT_A8_UNORM` (`65`).
    A8Unorm,
    /// `DXGI_FORMAT_BC1_UNORM` (`71`).
    Bc1Unorm,
    /// `DXGI_FORMAT_BC1_UNORM_SRGB` (`72`).
    Bc1UnormSrgb,
    /// `DXGI_FORMAT_BC2_UNORM` (`74`).
    Bc2Unorm,
    /// `DXGI_FORMAT_BC2_UNORM_SRGB` (`75`).
    Bc2UnormSrgb,
    /// `DXGI_FORMAT_BC3_UNORM` (`77`).
    Bc3Unorm,
    /// `DXGI_FORMAT_BC3_UNORM_SRGB` (`78`).
    Bc3UnormSrgb,
    /// `DXGI_FORMAT_BC4_UNORM` (`80`).
    Bc4Unorm,
    /// `DXGI_FORMAT_BC4_SNORM` (`81`).
    Bc4Snorm,
    /// `DXGI_FORMAT_BC5_UNORM` (`83`).
    Bc5Unorm,
    /// `DXGI_FORMAT_BC5_SNORM` (`84`).
    Bc5Snorm,
    /// `DXGI_FORMAT_B8G8R8A8_UNORM` (`87`).
    B8G8R8A8Unorm,
    /// `DXGI_FORMAT_B8G8R8A8_UNORM_SRGB` (`91`).
    B8G8R8A8UnormSrgb,
    /// `DXGI_FORMAT_BC6H_UF16` (`95`).
    Bc6hUf16,
    /// `DXGI_FORMAT_BC6H_SF16` (`96`).
    Bc6hSf16,
    /// `DXGI_FORMAT_BC7_UNORM` (`98`).
    Bc7Unorm,
    /// `DXGI_FORMAT_BC7_UNORM_SRGB` (`99`).
    Bc7UnormSrgb,
    /// Any other `DXGI_FORMAT` numeric value preserved verbatim.
    Unknown(u32),
}

impl DxgiFormat {
    /// Converts a raw Microsoft `DXGI_FORMAT` integer into [`DxgiFormat`].
    pub fn from_u32(value: u32) -> Self {
        match value {
            2 => Self::R32G32B32A32Float,
            10 => Self::R16G16B16A16Float,
            11 => Self::R16G16B16A16Unorm,
            24 => Self::R10G10B10A2Unorm,
            28 => Self::R8G8B8A8Unorm,
            29 => Self::R8G8B8A8UnormSrgb,
            61 => Self::R8Unorm,
            65 => Self::A8Unorm,
            71 => Self::Bc1Unorm,
            72 => Self::Bc1UnormSrgb,
            74 => Self::Bc2Unorm,
            75 => Self::Bc2UnormSrgb,
            77 => Self::Bc3Unorm,
            78 => Self::Bc3UnormSrgb,
            80 => Self::Bc4Unorm,
            81 => Self::Bc4Snorm,
            83 => Self::Bc5Unorm,
            84 => Self::Bc5Snorm,
            87 => Self::B8G8R8A8Unorm,
            91 => Self::B8G8R8A8UnormSrgb,
            95 => Self::Bc6hUf16,
            96 => Self::Bc6hSf16,
            98 => Self::Bc7Unorm,
            99 => Self::Bc7UnormSrgb,
            other => Self::Unknown(other),
        }
    }

    /// Converts this format back to its official Microsoft `DXGI_FORMAT` integer value.
    pub fn to_u32(self) -> u32 {
        match self {
            Self::R32G32B32A32Float => 2,
            Self::R16G16B16A16Float => 10,
            Self::R16G16B16A16Unorm => 11,
            Self::R10G10B10A2Unorm => 24,
            Self::R8G8B8A8Unorm => 28,
            Self::R8G8B8A8UnormSrgb => 29,
            Self::R8Unorm => 61,
            Self::A8Unorm => 65,
            Self::Bc1Unorm => 71,
            Self::Bc1UnormSrgb => 72,
            Self::Bc2Unorm => 74,
            Self::Bc2UnormSrgb => 75,
            Self::Bc3Unorm => 77,
            Self::Bc3UnormSrgb => 78,
            Self::Bc4Unorm => 80,
            Self::Bc4Snorm => 81,
            Self::Bc5Unorm => 83,
            Self::Bc5Snorm => 84,
            Self::B8G8R8A8Unorm => 87,
            Self::B8G8R8A8UnormSrgb => 91,
            Self::Bc6hUf16 => 95,
            Self::Bc6hSf16 => 96,
            Self::Bc7Unorm => 98,
            Self::Bc7UnormSrgb => 99,
            Self::Unknown(raw) => raw,
        }
    }

    /// Returns `true` if this format uses an sRGB transfer curve.
    pub fn is_srgb(self) -> bool {
        matches!(
            self,
            Self::R8G8B8A8UnormSrgb
                | Self::B8G8R8A8UnormSrgb
                | Self::Bc1UnormSrgb
                | Self::Bc2UnormSrgb
                | Self::Bc3UnormSrgb
                | Self::Bc7UnormSrgb
        )
    }

    /// Returns `true` if this format is BC1–BC7 block-compressed.
    pub fn is_block_compressed(self) -> bool {
        matches!(
            self,
            Self::Bc1Unorm
                | Self::Bc1UnormSrgb
                | Self::Bc2Unorm
                | Self::Bc2UnormSrgb
                | Self::Bc3Unorm
                | Self::Bc3UnormSrgb
                | Self::Bc4Unorm
                | Self::Bc4Snorm
                | Self::Bc5Unorm
                | Self::Bc5Snorm
                | Self::Bc6hUf16
                | Self::Bc6hSf16
                | Self::Bc7Unorm
                | Self::Bc7UnormSrgb
        )
    }

    /// Returns the sRGB or linear counterpart of this format when a paired transfer-curve
    /// variant exists (`RGBA8`, `BGRA8`, `BC1`, `BC2`, `BC3`, `BC7`), or `self` unchanged for
    /// formats without an sRGB counterpart (`BC4`, `BC5`, `BC6H`, float, or single-channel).
    #[must_use]
    pub const fn with_srgb(self, srgb: bool) -> Self {
        match (self, srgb) {
            (Self::R8G8B8A8Unorm, true) => Self::R8G8B8A8UnormSrgb,
            (Self::R8G8B8A8UnormSrgb, false) => Self::R8G8B8A8Unorm,
            (Self::B8G8R8A8Unorm, true) => Self::B8G8R8A8UnormSrgb,
            (Self::B8G8R8A8UnormSrgb, false) => Self::B8G8R8A8Unorm,
            (Self::Bc1Unorm, true) => Self::Bc1UnormSrgb,
            (Self::Bc1UnormSrgb, false) => Self::Bc1Unorm,
            (Self::Bc2Unorm, true) => Self::Bc2UnormSrgb,
            (Self::Bc2UnormSrgb, false) => Self::Bc2Unorm,
            (Self::Bc3Unorm, true) => Self::Bc3UnormSrgb,
            (Self::Bc3UnormSrgb, false) => Self::Bc3Unorm,
            (Self::Bc7Unorm, true) => Self::Bc7UnormSrgb,
            (Self::Bc7UnormSrgb, false) => Self::Bc7Unorm,
            _ => self,
        }
    }
}

/// Physical container layout detected for a `.swatchbin` / `.pb` texture asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwatchContainerKind {
    /// `'Grub'` bundle containing a PC (`ver_major == 0`) `TXCB` blob with `TXCH` metadata.
    GrubPcTxch,
    /// `'Grub'` bundle containing a Durango (`ver_major == 2`) `TXCB` blob with `TXCH` metadata.
    GrubDurangoTxch,
    /// `'Grub'` bundle containing a `TXCB` blob with an inline direct `TXCB` header.
    GrubDirectTxcb,
    /// Standalone extracted `TXCB` header + pixel payload.
    DirectTxcb,
    /// Standalone extracted `TXCH` header payload.
    DirectTxch,
    /// `.pb` packed texture container variant.
    PbContainer,
}

/// Parsed texture metadata summary from a `.swatchbin` or `.pb` asset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwatchBinSummary {
    /// Detected container layout.
    pub container_kind: SwatchContainerKind,
    /// Texture width in texels.
    pub width: u32,
    /// Texture height in texels.
    pub height: u32,
    /// Texture depth in slices (`1` for 2D textures).
    pub depth: u32,
    /// Number of mipmap levels.
    pub mip_count: u16,
    /// Array slice count (`6` for a standard single cubemap).
    pub array_size: u16,
    /// Resolved DXGI pixel format.
    pub dxgi_format: DxgiFormat,
    /// `true` when texture metadata flags indicate a cubemap.
    pub is_cubemap: bool,
    /// Optional formatted GUID (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`) when present.
    pub texture_guid: Option<String>,
    /// `TXCB` blob major version (`0` PC, `2` Durango, or `1` direct).
    pub txcb_version_major: u8,
    /// `TXCB` blob minor version.
    pub txcb_version_minor: u8,
    /// Raw ForzaTech encoding ID when parsed from a `TXCH` header.
    pub encoding_id: Option<u32>,
    /// Raw ForzaTech transcoding ID when parsed from a `TXCH` header.
    pub transcoding_id: Option<u32>,
    /// Raw ForzaTech color profile when parsed from a `TXCH` header.
    pub color_profile: Option<u32>,
    /// Byte size of the texture pixel data payload.
    pub payload_size: usize,
    /// Total inspected input length in bytes.
    pub total_bytes: usize,
}

/// Specification used by fixture encoders to construct valid `.swatchbin` / `.pb` buffers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwatchBinSpec {
    /// Width in texels (`1..=65536`).
    pub width: u32,
    /// Height in texels (`1..=65536`).
    pub height: u32,
    /// Depth in slices (`>= 1`).
    pub depth: u32,
    /// Number of mipmap levels (`>= 1`).
    pub mip_count: u16,
    /// Texture array slices (`>= 1`).
    pub array_size: u16,
    /// Desired DXGI pixel format.
    pub dxgi_format: DxgiFormat,
    /// Whether this texture is a cubemap.
    pub is_cubemap: bool,
    /// Optional 16-byte Microsoft GUID.
    pub guid: Option<[u8; 16]>,
}

/// Parses a `.swatchbin` or `.pb` texture buffer (`is_pb_hint = true` tags `.pb` containers).
pub fn parse_swatchbin(bytes: &[u8], is_pb_hint: bool) -> Result<SwatchBinSummary, FormatError> {
    if bytes.len() < 4 {
        return Err(FormatError::Truncated {
            context: "swatchbin.magic",
            offset: 0,
            needed: 4,
            available: bytes.len(),
        });
    }

    let magic = [bytes[0], bytes[1], bytes[2], bytes[3]];
    if magic == crate::modelbin::GRUB_MAGIC_LE || magic == crate::modelbin::GRUB_MAGIC_BE {
        return parse_grub_swatchbin(bytes, is_pb_hint);
    }

    if magic == TXCB_MAGIC || magic == TXCB_MAGIC_LE {
        let mut summary = parse_direct_txcb(bytes, bytes.len())?;
        if is_pb_hint {
            summary.container_kind = SwatchContainerKind::PbContainer;
        }
        return Ok(summary);
    }

    if magic == TXCH_MAGIC || magic == TXCH_MAGIC_LE {
        let mut summary = parse_pc_txch(&bytes[4..], 0, 0, 0, bytes.len())?;
        summary.container_kind = if is_pb_hint {
            SwatchContainerKind::PbContainer
        } else {
            SwatchContainerKind::DirectTxch
        };
        return Ok(summary);
    }

    Err(FormatError::InvalidMagic {
        format: "swatchbin",
        expected: "b\"burG\", b\"Grub\", b\"TXCB\", b\"BCXT\", b\"TXCH\", or b\"HCXT\"",
        found: magic.to_vec(),
    })
}

fn parse_grub_swatchbin(bytes: &[u8], is_pb_hint: bool) -> Result<SwatchBinSummary, FormatError> {
    let bundle = GrubBundle::parse(bytes)?;
    let txcb = bundle
        .blobs
        .iter()
        .find(|b| b.tag == *b"TXCB")
        .ok_or_else(|| FormatError::CorruptArchive {
            context: "swatchbin.grub",
            detail: "Grub bundle does not contain a TXCB blob".to_string(),
        })?;

    if let Some(txch) = txcb.find_metadata(*b"TXCH") {
        let mut summary = if txcb.version_major == 2 {
            parse_durango_txch(
                txch.data,
                txcb.version_major,
                txcb.version_minor,
                txcb.data.len(),
                bytes.len(),
            )?
        } else {
            parse_pc_txch(
                txch.data,
                txcb.version_major,
                txcb.version_minor,
                txcb.data.len(),
                bytes.len(),
            )?
        };
        if is_pb_hint {
            summary.container_kind = SwatchContainerKind::PbContainer;
        }
        return Ok(summary);
    }

    // Fallback: direct TXCB header embedded inside the Grub TXCB blob payload.
    let mut summary = parse_direct_txcb(txcb.data, bytes.len())?;
    summary.container_kind = if is_pb_hint {
        SwatchContainerKind::PbContainer
    } else {
        SwatchContainerKind::GrubDirectTxcb
    };
    summary.txcb_version_major = txcb.version_major;
    summary.txcb_version_minor = txcb.version_minor;
    Ok(summary)
}

/// Reads the values of the first list of a PC `TXCH` header: the encoding ID, then the byte
/// size of the largest mip of each slice. A node is the offset of its value and the offset of
/// the next node, both from the start of the header, with `-1` after the last one.
fn read_txch_params(txch: &[u8], first: i32) -> Result<Vec<u32>, FormatError> {
    const CONTEXT: &str = "swatchbin.pc_txch.params";
    let at = |offset: i32| {
        usize::try_from(offset).map_err(|_| FormatError::CorruptArchive {
            context: CONTEXT,
            detail: format!("negative parameter offset {offset}"),
        })
    };
    let reader = ByteReader::new(txch);
    let mut params = Vec::new();
    let mut visited = Vec::new();
    let mut node = first;
    while node != -1 {
        if visited.len() >= MAX_TXCH_PARAM_NODES {
            return Err(FormatError::BoundsOverflow {
                context: CONTEXT,
                detail: format!("parameter chain exceeded safety cap {MAX_TXCH_PARAM_NODES}"),
            });
        }
        if visited.contains(&node) {
            return Err(FormatError::CorruptArchive {
                context: CONTEXT,
                detail: format!("cyclic TXCH parameter offset detected at {node}"),
            });
        }
        visited.push(node);
        let mut fields = ByteReader::new(reader.slice_at(at(node)?, 8, CONTEXT)?);
        let value = fields.read_i32_le(CONTEXT)?;
        node = fields.read_i32_le(CONTEXT)?;
        params
            .push(ByteReader::new(reader.slice_at(at(value)?, 4, CONTEXT)?).read_u32_le(CONTEXT)?);
    }
    Ok(params)
}

fn parse_pc_txch(
    txch: &[u8],
    txcb_ver_major: u8,
    txcb_ver_minor: u8,
    payload_size: usize,
    total_bytes: usize,
) -> Result<SwatchBinSummary, FormatError> {
    let mut reader = ByteReader::new(txch);
    let offset1 = reader.read_i32_le("swatchbin.pc_txch.offset1")?;
    // The second list places every mip in the payload. The mips follow each other without a
    // gap, slice by slice, so nothing here needs it.
    let _offset2 = reader.read_i32_le("swatchbin.pc_txch.offset2")?;
    let guid = reader.read_array::<16>("swatchbin.pc_txch.guid")?;
    let width = reader.read_u32_le("swatchbin.pc_txch.width")?;
    let height = reader.read_u32_le("swatchbin.pc_txch.height")?;
    let depth = reader.read_u32_le("swatchbin.pc_txch.depth")?;
    let num_slices = reader.read_u16_le("swatchbin.pc_txch.num_slices")?;
    let mip_levels = u16::from(reader.read_u8("swatchbin.pc_txch.mip_levels")?);
    let flags = reader.read_u8("swatchbin.pc_txch.flags")?;
    let transcoding = reader.read_u32_le("swatchbin.pc_txch.transcoding")?;
    let _color_profile_2 = reader.read_u32_le("swatchbin.pc_txch.color_profile_2")?;
    let color_profile = reader.read_u32_le("swatchbin.pc_txch.color_profile")?;

    validate_dimensions(width, height, depth.max(1), mip_levels, num_slices.max(1))?;

    let params = read_txch_params(txch, offset1)?;
    let encoding_id = params.first().copied();
    let dxgi_format = resolve_forzatech_dxgi(encoding_id, transcoding, color_profile);

    Ok(SwatchBinSummary {
        container_kind: SwatchContainerKind::GrubPcTxch,
        width,
        height,
        depth: depth.max(1),
        mip_count: mip_levels,
        array_size: num_slices.max(1),
        dxgi_format,
        is_cubemap: (flags & 0x01) != 0,
        texture_guid: Some(format_guid(guid)),
        txcb_version_major: txcb_ver_major,
        txcb_version_minor: txcb_ver_minor,
        encoding_id,
        transcoding_id: Some(transcoding),
        color_profile: Some(color_profile),
        payload_size,
        total_bytes,
    })
}

fn parse_durango_txch(
    txch: &[u8],
    txcb_ver_major: u8,
    txcb_ver_minor: u8,
    payload_size: usize,
    total_bytes: usize,
) -> Result<SwatchBinSummary, FormatError> {
    let mut reader = ByteReader::new(txch);
    let guid = reader.read_array::<16>("swatchbin.durango_txch.guid")?;
    let base_w = u32::from(reader.read_u16_le("swatchbin.durango_txch.base_w")?);
    let base_h = u32::from(reader.read_u16_le("swatchbin.durango_txch.base_h")?);
    let depth_slices = reader.read_u16_le("swatchbin.durango_txch.depth_slices")?;
    let full_w = u32::from(reader.read_u16_le("swatchbin.durango_txch.full_w")?);
    let full_h = u32::from(reader.read_u16_le("swatchbin.durango_txch.full_h")?);
    let _unk_mip = reader.read_u16_le("swatchbin.durango_txch.unk_mip")?;
    let num_mips = u16::from(reader.read_u8("swatchbin.durango_txch.num_mips")?);
    let full_mips = u16::from(reader.read_u8("swatchbin.durango_txch.full_mips")?);
    let _base_mip = reader.read_u8("swatchbin.durango_txch.base_mip")?;
    let raw_flags = reader.read_u32_le("swatchbin.durango_txch.raw_flags")?;

    let width = full_w.max(base_w);
    let height = full_h.max(base_h);
    let mip_count = full_mips.max(num_mips);
    let array_size = depth_slices.max(1);
    validate_dimensions(width, height, 1, mip_count, array_size)?;

    let is_cubemap = (raw_flags & 0x01) != 0;
    let encoding = (raw_flags >> 5) & 0x3F;
    let transcoding = (raw_flags >> 11) & 0x3F;
    let color_profile = (raw_flags >> 20) & 0x07;
    let dxgi_format = resolve_forzatech_dxgi(Some(encoding), transcoding, color_profile);

    Ok(SwatchBinSummary {
        container_kind: SwatchContainerKind::GrubDurangoTxch,
        width,
        height,
        depth: 1,
        mip_count,
        array_size,
        dxgi_format,
        is_cubemap,
        texture_guid: Some(format_guid(guid)),
        txcb_version_major: txcb_ver_major,
        txcb_version_minor: txcb_ver_minor,
        encoding_id: Some(encoding),
        transcoding_id: Some(transcoding),
        color_profile: Some(color_profile),
        payload_size,
        total_bytes,
    })
}

fn parse_direct_txcb(bytes: &[u8], total_bytes: usize) -> Result<SwatchBinSummary, FormatError> {
    parse_direct_txcb_header(bytes, bytes.len(), total_bytes)
}

fn parse_direct_txcb_header(
    header_bytes: &[u8],
    container_avail: usize,
    total_bytes: usize,
) -> Result<SwatchBinSummary, FormatError> {
    let mut reader = ByteReader::new(header_bytes);
    let magic = reader.read_array::<4>("swatchbin.direct_txcb.magic")?;
    if magic != TXCB_MAGIC && magic != TXCB_MAGIC_LE {
        return Err(FormatError::InvalidMagic {
            format: "txcb",
            expected: "b\"TXCB\" or b\"BCXT\"",
            found: magic.to_vec(),
        });
    }
    let version = reader.read_u16_le("swatchbin.direct_txcb.version")?;
    if version != 1 {
        return Err(FormatError::UnsupportedVersion {
            format: "txcb",
            version: version.to_string(),
        });
    }
    let flags = reader.read_u16_le("swatchbin.direct_txcb.flags")?;
    let width = reader.read_u32_le("swatchbin.direct_txcb.width")?;
    let height = reader.read_u32_le("swatchbin.direct_txcb.height")?;
    let depth = reader.read_u32_le("swatchbin.direct_txcb.depth")?;
    let mip_count = reader.read_u16_le("swatchbin.direct_txcb.mip_count")?;
    let array_size = reader.read_u16_le("swatchbin.direct_txcb.array_size")?;
    let dxgi_raw = reader.read_u32_le("swatchbin.direct_txcb.dxgi_format")?;
    let payload_size = reader.read_u32_le("swatchbin.direct_txcb.payload_size")? as usize;

    validate_dimensions(width, height, depth, mip_count, array_size)?;

    let texture_guid = if (flags & 0x02) != 0 {
        Some(format_guid(
            reader.read_array::<16>("swatchbin.direct_txcb.guid")?,
        ))
    } else {
        None
    };

    // Verify declared payload fits within the backing container without reading multi-MB pixels.
    let header_end = reader.position();
    let needed_end =
        header_end
            .checked_add(payload_size)
            .ok_or_else(|| FormatError::BoundsOverflow {
                context: "swatchbin.direct_txcb.payload",
                detail: format!(
                    "header offset {header_end} + payload_size {payload_size} overflowed"
                ),
            })?;
    if needed_end > container_avail {
        return Err(FormatError::Truncated {
            context: "swatchbin.direct_txcb.payload",
            offset: header_end,
            needed: payload_size,
            available: container_avail.saturating_sub(header_end),
        });
    }

    Ok(SwatchBinSummary {
        container_kind: SwatchContainerKind::DirectTxcb,
        width,
        height,
        depth,
        mip_count,
        array_size,
        dxgi_format: DxgiFormat::from_u32(dxgi_raw),
        is_cubemap: (flags & 0x01) != 0,
        texture_guid,
        txcb_version_major: version as u8,
        txcb_version_minor: 0,
        encoding_id: None,
        transcoding_id: None,
        color_profile: None,
        payload_size,
        total_bytes,
    })
}

/// Inspects an on-disk `.swatchbin` or `.pb` texture file by reading only its `'Grub'`, `TXCH`,
/// or `TXCB` headers and validating payload bounds against file metadata without loading
/// multi-megabyte mip payloads into RAM.
pub fn inspect_swatchbin_file(
    file: &mut File,
    is_pb_hint: bool,
) -> Result<SwatchBinSummary, FormatError> {
    const SMALL_FILE_THRESHOLD: usize = 64 * 1024;

    let file_len = file.metadata()?.len();
    let total_bytes = usize::try_from(file_len).map_err(|_| FormatError::BoundsOverflow {
        context: "swatchbin.file_len",
        detail: format!("file length {file_len} exceeds usize"),
    })?;

    if total_bytes <= SMALL_FILE_THRESHOLD {
        file.seek(SeekFrom::Start(0))?;
        let buf = read_exact_from_file(file, total_bytes, 0, "swatchbin.file")?;
        return parse_swatchbin(&buf, is_pb_hint);
    }

    file.seek(SeekFrom::Start(0))?;
    let prefix = read_exact_from_file(file, SMALL_FILE_THRESHOLD, 0, "swatchbin.prefix")?;
    let magic = [prefix[0], prefix[1], prefix[2], prefix[3]];

    if magic == GRUB_MAGIC_LE || magic == GRUB_MAGIC_BE {
        return inspect_grub_swatchbin_file(file, &prefix, total_bytes, is_pb_hint);
    }
    if magic == TXCB_MAGIC || magic == TXCB_MAGIC_LE {
        let mut summary = parse_direct_txcb_header(&prefix, total_bytes, total_bytes)?;
        if is_pb_hint {
            summary.container_kind = SwatchContainerKind::PbContainer;
        }
        return Ok(summary);
    }
    if magic == TXCH_MAGIC || magic == TXCH_MAGIC_LE {
        let mut summary = parse_pc_txch(&prefix[4..], 0, 0, 0, total_bytes)?;
        summary.container_kind = if is_pb_hint {
            SwatchContainerKind::PbContainer
        } else {
            SwatchContainerKind::DirectTxch
        };
        return Ok(summary);
    }

    Err(FormatError::InvalidMagic {
        format: "swatchbin",
        expected: "b\"burG\", b\"Grub\", b\"TXCB\", b\"BCXT\", b\"TXCH\", or b\"HCXT\"",
        found: magic.to_vec(),
    })
}

fn read_exact_from_file(
    file: &mut File,
    len: usize,
    offset: usize,
    context: &'static str,
) -> Result<Vec<u8>, FormatError> {
    let mut buf = vec![0u8; len];
    let mut total = 0usize;
    while total < len {
        match file.read(&mut buf[total..]) {
            Ok(0) => {
                return Err(FormatError::Truncated {
                    context,
                    offset: offset.saturating_add(total),
                    needed: len - total,
                    available: 0,
                });
            }
            Ok(n) => total += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(FormatError::Io(e)),
        }
    }
    Ok(buf)
}

fn inspect_grub_swatchbin_file(
    file: &mut File,
    prefix: &[u8],
    total_bytes: usize,
    is_pb_hint: bool,
) -> Result<SwatchBinSummary, FormatError> {
    let mut hreader = ByteReader::new(prefix);
    let magic = hreader.read_array::<4>("grub.magic")?;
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
    let version_major = hreader.read_u8("grub.version_major")?;
    let version_minor = hreader.read_u8("grub.version_minor")?;
    if version_major == 0 {
        return Err(FormatError::UnsupportedVersion {
            format: "grub",
            version: format!("{version_major}.{version_minor}"),
        });
    }
    let (header_len, blob_count) = if version_major == 1 && version_minor == 0 {
        let cnt = u32::from(hreader.read_u16(endian, "grub.v1_0.blob_count")?);
        hreader.skip(8, "grub.v1_0.reserved")?;
        (16usize, cnt)
    } else {
        let _reserved = hreader.read_u16(endian, "grub.v1_1.reserved")?;
        let header_size = hreader.read_u32(endian, "grub.v1_1.header_size")?;
        let total_size = hreader.read_u32(endian, "grub.v1_1.total_size")?;
        let cnt = hreader.read_u32(endian, "grub.v1_1.blob_count")?;
        if header_size != 0 && (header_size as usize) > total_bytes {
            return Err(FormatError::Truncated {
                context: "grub.v1_1.header_size",
                offset: 0,
                needed: header_size as usize,
                available: total_bytes,
            });
        }
        if total_size != 0 && (total_size as usize) > total_bytes {
            return Err(FormatError::Truncated {
                context: "grub.v1_1.total_size",
                offset: 0,
                needed: total_size as usize,
                available: total_bytes,
            });
        }
        (20usize, cnt)
    };

    let blob_count_usize =
        usize::try_from(blob_count).map_err(|_| FormatError::BoundsOverflow {
            context: "grub.blob_count",
            detail: format!("blob_count {blob_count} does not fit in usize"),
        })?;
    let _ = checked_capacity(
        blob_count_usize,
        24,
        total_bytes.saturating_sub(header_len),
        MAX_GRUB_BLOBS,
        "grub.blobs",
    )?;
    let blob_table_len =
        blob_count_usize
            .checked_mul(24)
            .ok_or_else(|| FormatError::BoundsOverflow {
                context: "grub.blobs",
                detail: "blob table byte length overflow".to_owned(),
            })?;

    file.seek(SeekFrom::Start(header_len as u64))?;
    let blob_table = read_exact_from_file(file, blob_table_len, header_len, "grub.blobs")?;
    let mut breader = ByteReader::new(&blob_table);

    let max_total_metadata = (total_bytes / 4).clamp(64, MAX_GRUB_TOTAL_METADATA);
    let max_total_metadata_bytes = total_bytes
        .saturating_mul(4)
        .clamp(16 * 1024, MAX_GRUB_TOTAL_METADATA_BYTES);
    let mut total_metadata = 0usize;
    let mut total_metadata_bytes = 0usize;

    struct FoundTxcb {
        ver_major: u8,
        ver_minor: u8,
        data_offset: usize,
        data_size: usize,
        txch: Option<Vec<u8>>,
    }
    let mut found_txcb: Option<FoundTxcb> = None;

    for _ in 0..blob_count_usize {
        let tag = breader.read_u32(endian, "grub.blob.tag")?.to_be_bytes();
        let ver_major = breader.read_u8("grub.blob.ver_major")?;
        let ver_minor = breader.read_u8("grub.blob.ver_minor")?;
        let metadata_count = usize::from(breader.read_u16(endian, "grub.blob.metadata_count")?);
        let metadata_offset = breader.read_u32(endian, "grub.blob.metadata_offset")? as usize;
        let data_offset = breader.read_u32(endian, "grub.blob.data_offset")? as usize;
        let data_size = breader.read_u32(endian, "grub.blob.data_size")? as usize;
        let _data_size_secondary = breader.read_u32(endian, "grub.blob.data_size_secondary")?;

        let data_end =
            data_offset
                .checked_add(data_size)
                .ok_or_else(|| FormatError::BoundsOverflow {
                    context: "grub.blob.data",
                    detail: format!("data_offset {data_offset} + data_size {data_size} overflowed"),
                })?;
        if data_end > total_bytes {
            return Err(FormatError::Truncated {
                context: "grub.blob.data",
                offset: data_offset,
                needed: data_size,
                available: total_bytes.saturating_sub(data_offset),
            });
        }

        let mut txch_payload: Option<Vec<u8>> = None;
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
                    detail: "total bundle metadata count overflowed usize".to_owned(),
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
                        detail: format!(
                            "metadata table byte length overflow for {metadata_count} entries"
                        ),
                    })?;
            let table_end = metadata_offset.checked_add(table_bytes).ok_or_else(|| {
                FormatError::BoundsOverflow {
                    context: "grub.metadata_table",
                    detail: "metadata table offset overflow".to_owned(),
                }
            })?;
            if table_end > total_bytes {
                return Err(FormatError::Truncated {
                    context: "grub.metadata_table",
                    offset: metadata_offset,
                    needed: table_bytes,
                    available: total_bytes.saturating_sub(metadata_offset),
                });
            }

            file.seek(SeekFrom::Start(metadata_offset as u64))?;
            let mtable =
                read_exact_from_file(file, table_bytes, metadata_offset, "grub.metadata_table")?;
            let mut mreader = ByteReader::new(&mtable);
            for meta_idx in 0..metadata_count {
                let entry_pos = metadata_offset.checked_add(meta_idx * 8).ok_or_else(|| {
                    FormatError::BoundsOverflow {
                        context: "grub.metadata_entry",
                        detail: "metadata entry offset overflow".to_owned(),
                    }
                })?;
                let meta_tag = mreader.read_u32(endian, "grub.metadata.tag")?.to_be_bytes();
                let flags = mreader.read_u16(endian, "grub.metadata.flags")?;
                let rel_offset = usize::from(mreader.read_u16(endian, "grub.metadata.offset")?);
                let meta_size = usize::from(flags >> 4);
                let payload_start = entry_pos.checked_add(rel_offset).ok_or_else(|| {
                    FormatError::BoundsOverflow {
                        context: "grub.metadata.payload_offset",
                        detail: format!(
                            "entry offset {entry_pos} + rel_offset {rel_offset} overflowed"
                        ),
                    }
                })?;
                let payload_end = payload_start.checked_add(meta_size).ok_or_else(|| {
                    FormatError::BoundsOverflow {
                        context: "grub.metadata.payload",
                        detail: "metadata payload end overflow".to_owned(),
                    }
                })?;
                if payload_end > total_bytes {
                    return Err(FormatError::Truncated {
                        context: "grub.metadata.payload",
                        offset: payload_start,
                        needed: meta_size,
                        available: total_bytes.saturating_sub(payload_start),
                    });
                }
                total_metadata_bytes =
                    total_metadata_bytes.checked_add(meta_size).ok_or_else(|| {
                        FormatError::BoundsOverflow {
                            context: "grub.total_metadata_bytes",
                            detail: "total bundle metadata payload bytes overflowed usize"
                                .to_owned(),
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
                if tag == *b"TXCB" && meta_tag == *b"TXCH" && txch_payload.is_none() {
                    file.seek(SeekFrom::Start(payload_start as u64))?;
                    txch_payload = Some(read_exact_from_file(
                        file,
                        meta_size,
                        payload_start,
                        "grub.metadata.payload",
                    )?);
                }
            }
        }

        if tag == *b"TXCB" && found_txcb.is_none() {
            found_txcb = Some(FoundTxcb {
                ver_major,
                ver_minor,
                data_offset,
                data_size,
                txch: txch_payload,
            });
        }
    }

    let txcb = found_txcb.ok_or_else(|| FormatError::CorruptArchive {
        context: "swatchbin.grub",
        detail: "Grub bundle does not contain a TXCB blob".to_owned(),
    })?;

    if let Some(ref txch) = txcb.txch {
        let mut summary = if txcb.ver_major == 2 {
            parse_durango_txch(
                txch,
                txcb.ver_major,
                txcb.ver_minor,
                txcb.data_size,
                total_bytes,
            )?
        } else {
            parse_pc_txch(
                txch,
                txcb.ver_major,
                txcb.ver_minor,
                txcb.data_size,
                total_bytes,
            )?
        };
        if is_pb_hint {
            summary.container_kind = SwatchContainerKind::PbContainer;
        }
        return Ok(summary);
    }

    let direct_read_len = txcb.data_size.min(64);
    file.seek(SeekFrom::Start(txcb.data_offset as u64))?;
    let direct_hdr = read_exact_from_file(
        file,
        direct_read_len,
        txcb.data_offset,
        "swatchbin.direct_txcb",
    )?;
    let mut summary = parse_direct_txcb_header(&direct_hdr, txcb.data_size, total_bytes)?;
    summary.container_kind = if is_pb_hint {
        SwatchContainerKind::PbContainer
    } else {
        SwatchContainerKind::GrubDirectTxcb
    };
    summary.txcb_version_major = txcb.ver_major;
    summary.txcb_version_minor = txcb.ver_minor;
    Ok(summary)
}

fn validate_dimensions(
    width: u32,
    height: u32,
    depth: u32,
    mip_count: u16,
    array_size: u16,
) -> Result<(), FormatError> {
    if width == 0 || height == 0 || depth == 0 || mip_count == 0 || array_size == 0 {
        return Err(FormatError::BoundsOverflow {
            context: "swatchbin.dimensions",
            detail: format!(
                "zero texture dimension or count (w={width}, h={height}, d={depth}, mips={mip_count}, array={array_size})"
            ),
        });
    }
    if width > MAX_TEXTURE_DIMENSION || height > MAX_TEXTURE_DIMENSION {
        return Err(FormatError::BoundsOverflow {
            context: "swatchbin.dimensions",
            detail: format!(
                "texture dimensions {width}x{height} exceed safety cap {MAX_TEXTURE_DIMENSION}"
            ),
        });
    }
    Ok(())
}

fn resolve_forzatech_dxgi(
    encoding_id: Option<u32>,
    transcoding: u32,
    color_profile: u32,
) -> DxgiFormat {
    let srgb = color_profile == 1;
    if transcoding > 1 {
        return match transcoding {
            2 => {
                if srgb {
                    DxgiFormat::Bc7UnormSrgb
                } else {
                    DxgiFormat::Bc7Unorm
                }
            }
            3 => DxgiFormat::Bc6hUf16,
            4 => DxgiFormat::Bc6hSf16,
            5 => {
                if srgb {
                    DxgiFormat::Bc1UnormSrgb
                } else {
                    DxgiFormat::Bc1Unorm
                }
            }
            6 => {
                if srgb {
                    DxgiFormat::Bc3UnormSrgb
                } else {
                    DxgiFormat::Bc3Unorm
                }
            }
            7 => DxgiFormat::Bc4Unorm,
            8 => DxgiFormat::Bc5Unorm,
            other => DxgiFormat::Unknown(other),
        };
    }

    match encoding_id {
        Some(0) => {
            if srgb {
                DxgiFormat::Bc1UnormSrgb
            } else {
                DxgiFormat::Bc1Unorm
            }
        }
        Some(1) => {
            if srgb {
                DxgiFormat::Bc2UnormSrgb
            } else {
                DxgiFormat::Bc2Unorm
            }
        }
        Some(2) => {
            if srgb {
                DxgiFormat::Bc3UnormSrgb
            } else {
                DxgiFormat::Bc3Unorm
            }
        }
        Some(3) => DxgiFormat::Bc4Unorm,
        Some(4) => DxgiFormat::Bc4Snorm,
        Some(5) => DxgiFormat::Bc5Unorm,
        Some(6) => DxgiFormat::Bc5Snorm,
        Some(7) => DxgiFormat::Bc6hUf16,
        Some(8) => DxgiFormat::Bc6hSf16,
        Some(9) => {
            if srgb {
                DxgiFormat::Bc7UnormSrgb
            } else {
                DxgiFormat::Bc7Unorm
            }
        }
        // 10 to 13 and 19 follow from the bytes per pixel in Forza Horizon 6. The size is
        // certain, the kind of number is not for 11.
        Some(10) => DxgiFormat::R32G32B32A32Float,
        Some(11) => DxgiFormat::R16G16B16A16Unorm,
        Some(12) => DxgiFormat::R16G16B16A16Float,
        Some(13) => DxgiFormat::R8G8B8A8Unorm.with_srgb(srgb),
        Some(19) => DxgiFormat::R8Unorm,
        // An engine number that nobody has seen a texture for, not a DXGI one.
        Some(_) => DxgiFormat::Unknown(0),
        None => DxgiFormat::Unknown(0),
    }
}

/// The engine's encoding ID and color profile for a format.
fn dxgi_to_forzatech_encoding(fmt: DxgiFormat) -> Result<(u32, u32), FormatError> {
    let encoding = match fmt {
        DxgiFormat::Bc1Unorm | DxgiFormat::Bc1UnormSrgb => 0,
        DxgiFormat::Bc2Unorm | DxgiFormat::Bc2UnormSrgb => 1,
        DxgiFormat::Bc3Unorm | DxgiFormat::Bc3UnormSrgb => 2,
        DxgiFormat::Bc4Unorm => 3,
        DxgiFormat::Bc4Snorm => 4,
        DxgiFormat::Bc5Unorm => 5,
        DxgiFormat::Bc5Snorm => 6,
        DxgiFormat::Bc6hUf16 => 7,
        DxgiFormat::Bc6hSf16 => 8,
        DxgiFormat::Bc7Unorm | DxgiFormat::Bc7UnormSrgb => 9,
        DxgiFormat::R32G32B32A32Float => 10,
        DxgiFormat::R16G16B16A16Unorm => 11,
        DxgiFormat::R16G16B16A16Float => 12,
        DxgiFormat::R8G8B8A8Unorm | DxgiFormat::R8G8B8A8UnormSrgb => 13,
        DxgiFormat::R8Unorm => 19,
        DxgiFormat::B8G8R8A8Unorm
        | DxgiFormat::B8G8R8A8UnormSrgb
        | DxgiFormat::R10G10B10A2Unorm
        | DxgiFormat::A8Unorm
        | DxgiFormat::Unknown(_) => {
            return Err(FormatError::UnsupportedVersion {
                format: "swatchbin",
                version: format!(
                    "pixel format {fmt:?}: the engine's number for it is not known. Save the texture as BC7 or RGBA8"
                ),
            });
        }
    };
    Ok((encoding, u32::from(fmt.is_srgb())))
}

/// Offset and size of every mip in a tightly packed payload, slice by slice. Every mip of a volume
/// keeps the full depth, unlike in a DDS file.
fn mip_layout(spec: &SwatchBinSpec) -> Result<Vec<(u32, u32)>, FormatError> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    for _ in 0..spec.array_size {
        for mip in 0..u32::from(spec.mip_count) {
            let side = |n: u32| n.checked_shr(mip).unwrap_or(0).max(1);
            let size = expected_texture_payload_bytes(
                side(spec.width),
                side(spec.height),
                spec.depth,
                1,
                1,
                spec.dxgi_format,
            )?
            .unwrap_or(0);
            let end = offset.saturating_add(size);
            let fits = |n: usize| {
                u32::try_from(n).map_err(|_| FormatError::BoundsOverflow {
                    context: "swatchbin.encode_pc",
                    detail: "the texture is larger than 4 GiB".to_owned(),
                })
            };
            out.push((fits(offset)?, fits(size)?));
            offset = end;
        }
    }
    Ok(out)
}

/// Builds a valid PC `'Grub'` `.swatchbin` (`TXCB` v0 + `TXCH` metadata) buffer, laid out like
/// the textures of Forza Horizon 6. `payload` is the whole mip chain, tightly packed, slice by
/// slice. The header describes that chain even when the payload is shorter.
pub fn encode_swatchbin_grub_pc(
    spec: &SwatchBinSpec,
    payload: &[u8],
) -> Result<Vec<u8>, FormatError> {
    validate_dimensions(
        spec.width,
        spec.height,
        spec.depth,
        spec.mip_count,
        spec.array_size,
    )?;
    if spec.mip_count > u16::from(u8::MAX) {
        return Err(FormatError::BoundsOverflow {
            context: "swatchbin.encode_pc",
            detail: "mip_count exceeds u8::MAX for PC TXCH".to_string(),
        });
    }

    let (encoding, color_profile) = dxgi_to_forzatech_encoding(spec.dxgi_format)?;
    let mips = mip_layout(spec)?;
    let slices = usize::from(spec.array_size);
    let too_large = |_| FormatError::BoundsOverflow {
        context: "swatchbin.encode_pc",
        detail: "the header does not fit its 32-bit offsets".to_owned(),
    };
    // Both lists are chains of nodes of 12 bytes: an offset, the next node, and a value.
    const HEADER: usize = 56;
    const NODE: usize = 12;
    let second = HEADER + NODE * (1 + slices);
    let next = |index: usize, count: usize, base: usize| {
        if index + 1 == count {
            Ok(-1)
        } else {
            i32::try_from(base + NODE * (index + 1)).map_err(too_large)
        }
    };

    let mut txch = Vec::with_capacity(second + NODE * mips.len());
    txch.extend_from_slice(&(HEADER as i32).to_le_bytes());
    txch.extend_from_slice(&i32::try_from(second).map_err(too_large)?.to_le_bytes());
    txch.extend_from_slice(&spec.guid.unwrap_or([0u8; 16]));
    txch.extend_from_slice(&spec.width.to_le_bytes());
    txch.extend_from_slice(&spec.height.to_le_bytes());
    txch.extend_from_slice(&spec.depth.to_le_bytes());
    txch.extend_from_slice(&spec.array_size.to_le_bytes());
    txch.push(spec.mip_count as u8);
    txch.push(u8::from(spec.is_cubemap));
    txch.extend_from_slice(&0u32.to_le_bytes()); // transcoding = 0 (use encoding)
    txch.extend_from_slice(&color_profile.to_le_bytes());
    txch.extend_from_slice(&color_profile.to_le_bytes());
    txch.extend_from_slice(&0u32.to_le_bytes());
    // The first list: the encoding, then the size of the largest mip of each slice. The sizes are
    // those of the second list, so these nodes point there. The words between the nodes repeat the
    // encoding, and the last one is the size of the first mip.
    let mips_per_slice = usize::from(spec.mip_count);
    for i in 0..=slices {
        let value_at = match i {
            0 => HEADER + 8,
            _ => second - 4 + NODE * mips_per_slice * (i - 1),
        };
        let word = if i == slices { mips[0].1 } else { encoding };
        txch.extend_from_slice(&i32::try_from(value_at).map_err(too_large)?.to_le_bytes());
        txch.extend_from_slice(&next(i, 1 + slices, HEADER)?.to_le_bytes());
        txch.extend_from_slice(&word.to_le_bytes());
    }
    // The second list: where each mip starts. Its size stands before the node, so the value
    // of a node is the size of the mip after it.
    for (i, &(offset, _)) in mips.iter().enumerate() {
        txch.extend_from_slice(&offset.to_le_bytes());
        txch.extend_from_slice(&next(i, mips.len(), second)?.to_le_bytes());
        if let Some((_, size)) = mips.get(i + 1) {
            txch.extend_from_slice(&size.to_le_bytes());
        }
    }

    let mut builder = GrubBundleBuilder::new_v1_1(Endianness::Little);
    builder.add_blob(*b"TXCB", 0, 0, payload.to_vec(), &[(*b"TXCH", 0, &txch)]);
    builder.build()
}

/// Builds a valid Durango `'Grub'` `.swatchbin` (`TXCB` v2 + Durango `TXCH` metadata) buffer.
pub fn encode_swatchbin_grub_durango(
    spec: &SwatchBinSpec,
    payload: &[u8],
) -> Result<Vec<u8>, FormatError> {
    validate_dimensions(
        spec.width,
        spec.height,
        spec.depth,
        spec.mip_count,
        spec.array_size,
    )?;
    let w16 = u16::try_from(spec.width).map_err(|_| FormatError::BoundsOverflow {
        context: "swatchbin.encode_durango",
        detail: "width exceeds u16::MAX for Durango TXCH".to_string(),
    })?;
    let h16 = u16::try_from(spec.height).map_err(|_| FormatError::BoundsOverflow {
        context: "swatchbin.encode_durango",
        detail: "height exceeds u16::MAX for Durango TXCH".to_string(),
    })?;
    if spec.mip_count > u16::from(u8::MAX) {
        return Err(FormatError::BoundsOverflow {
            context: "swatchbin.encode_durango",
            detail: "mip_count exceeds u8::MAX for Durango TXCH".to_string(),
        });
    }
    // The Durango TXCH header has no depth field (readers assume depth 1), so a volume
    // texture's slices would sit behind a header that describes a single 2D slice.
    if spec.depth > 1 {
        return Err(FormatError::BoundsOverflow {
            context: "swatchbin.encode_durango",
            detail: format!(
                "3D volume textures (depth {}) cannot be stored in a Durango TXCH container; use grub-pc or direct-txcb",
                spec.depth
            ),
        });
    }

    let (encoding, color_profile) = dxgi_to_forzatech_encoding(spec.dxgi_format)?;
    let raw_flags =
        u32::from(spec.is_cubemap) | ((encoding & 0x3F) << 5) | ((color_profile & 0x07) << 20);

    let mut txch = Vec::with_capacity(35);
    txch.extend_from_slice(&spec.guid.unwrap_or([0u8; 16]));
    txch.extend_from_slice(&w16.to_le_bytes());
    txch.extend_from_slice(&h16.to_le_bytes());
    txch.extend_from_slice(&spec.array_size.to_le_bytes());
    txch.extend_from_slice(&w16.to_le_bytes());
    txch.extend_from_slice(&h16.to_le_bytes());
    txch.extend_from_slice(&0u16.to_le_bytes());
    txch.push(spec.mip_count as u8);
    txch.push(spec.mip_count as u8);
    txch.push(0u8);
    txch.extend_from_slice(&raw_flags.to_le_bytes());

    let mut builder = GrubBundleBuilder::new_v1_1(Endianness::Little);
    builder.add_blob(*b"TXCB", 2, 0, payload.to_vec(), &[(*b"TXCH", 0, &txch)]);
    builder.build()
}

/// Builds a standalone direct `TXCB` texture buffer (also used for `.pb` direct fixtures).
pub fn encode_direct_txcb(spec: &SwatchBinSpec, payload: &[u8]) -> Result<Vec<u8>, FormatError> {
    validate_dimensions(
        spec.width,
        spec.height,
        spec.depth,
        spec.mip_count,
        spec.array_size,
    )?;
    let payload_len_u32 =
        u32::try_from(payload.len()).map_err(|_| FormatError::BoundsOverflow {
            context: "swatchbin.encode_direct_txcb",
            detail: "payload exceeds u32::MAX".to_string(),
        })?;
    let mut flags = u16::from(spec.is_cubemap);
    if spec.guid.is_some() {
        flags |= 0x02;
    }

    let mut out = Vec::with_capacity(32 + usize::from(spec.guid.is_some()) * 16 + payload.len());
    out.extend_from_slice(&TXCB_MAGIC);
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&spec.width.to_le_bytes());
    out.extend_from_slice(&spec.height.to_le_bytes());
    out.extend_from_slice(&spec.depth.to_le_bytes());
    out.extend_from_slice(&spec.mip_count.to_le_bytes());
    out.extend_from_slice(&spec.array_size.to_le_bytes());
    out.extend_from_slice(&spec.dxgi_format.to_u32().to_le_bytes());
    out.extend_from_slice(&payload_len_u32.to_le_bytes());
    if let Some(guid) = spec.guid {
        out.extend_from_slice(&guid);
    }
    out.extend_from_slice(payload);
    Ok(out)
}

/// Parses a `.swatchbin` or `.pb` texture container and returns both its [`SwatchBinSummary`]
/// and the borrowed raw mip-chain pixel payload slice.
pub fn extract_swatchbin_payload(
    bytes: &[u8],
    is_pb_hint: bool,
) -> Result<(SwatchBinSummary, &[u8]), FormatError> {
    if bytes.len() < 4 {
        return Err(FormatError::Truncated {
            context: "swatchbin.magic",
            offset: 0,
            needed: 4,
            available: bytes.len(),
        });
    }

    let magic = [bytes[0], bytes[1], bytes[2], bytes[3]];
    if magic == GRUB_MAGIC_LE || magic == GRUB_MAGIC_BE {
        let bundle = GrubBundle::parse(bytes)?;
        let txcb = bundle
            .blobs
            .iter()
            .find(|b| b.tag == *b"TXCB")
            .ok_or_else(|| FormatError::CorruptArchive {
                context: "swatchbin.grub",
                detail: "Grub bundle does not contain a TXCB blob".to_owned(),
            })?;

        if let Some(txch) = txcb.find_metadata(*b"TXCH") {
            let mut summary = if txcb.version_major == 2 {
                parse_durango_txch(
                    txch.data,
                    txcb.version_major,
                    txcb.version_minor,
                    txcb.data.len(),
                    bytes.len(),
                )?
            } else {
                parse_pc_txch(
                    txch.data,
                    txcb.version_major,
                    txcb.version_minor,
                    txcb.data.len(),
                    bytes.len(),
                )?
            };
            if is_pb_hint {
                summary.container_kind = SwatchContainerKind::PbContainer;
            }
            return Ok((summary, txcb.data));
        }

        let mut summary = parse_direct_txcb(txcb.data, bytes.len())?;
        let header_end = 32 + usize::from(summary.texture_guid.is_some()) * 16;
        let payload = &txcb.data[header_end..header_end + summary.payload_size];
        summary.container_kind = if is_pb_hint {
            SwatchContainerKind::PbContainer
        } else {
            SwatchContainerKind::GrubDirectTxcb
        };
        summary.txcb_version_major = txcb.version_major;
        summary.txcb_version_minor = txcb.version_minor;
        return Ok((summary, payload));
    }

    if magic == TXCB_MAGIC || magic == TXCB_MAGIC_LE {
        let mut summary = parse_direct_txcb(bytes, bytes.len())?;
        if is_pb_hint {
            summary.container_kind = SwatchContainerKind::PbContainer;
        }
        let header_end = 32 + usize::from(summary.texture_guid.is_some()) * 16;
        let payload = &bytes[header_end..header_end + summary.payload_size];
        return Ok((summary, payload));
    }

    if magic == TXCH_MAGIC || magic == TXCH_MAGIC_LE {
        return Err(FormatError::CorruptArchive {
            context: "swatchbin.extract",
            detail: "standalone TXCH metadata stub contains no embedded TXCB pixel payload"
                .to_owned(),
        });
    }

    Err(FormatError::InvalidMagic {
        format: "swatchbin",
        expected: "b\"burG\", b\"Grub\", b\"TXCB\", b\"BCXT\", b\"TXCH\", or b\"HCXT\"",
        found: magic.to_vec(),
    })
}
