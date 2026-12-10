//! ForzaTech `.swatchbin` / `.pb` texture container and `TXCB` / `TXCH` metadata parser.

use serde::{Deserialize, Serialize};

use crate::error::FormatError;
use crate::modelbin::{GrubBundle, GrubBundleBuilder};
use crate::reader::{format_guid, ByteReader, Endianness};

/// Maximum number of linked parameter nodes walked in a PC `TXCH` header (cycle / DoS guard).
pub const MAX_TXCH_PARAM_NODES: usize = 64;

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

fn parse_pc_txch(
    txch: &[u8],
    txcb_ver_major: u8,
    txcb_ver_minor: u8,
    payload_size: usize,
    total_bytes: usize,
) -> Result<SwatchBinSummary, FormatError> {
    let mut reader = ByteReader::new(txch);
    let offset1 = reader.read_i32_le("swatchbin.pc_txch.offset1")?;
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

    let mut params = Vec::new();
    if offset1 >= 0 {
        let mut visited = Vec::new();
        let mut cur = offset1;
        while cur != -1 {
            if cur < 0 {
                return Err(FormatError::CorruptArchive {
                    context: "swatchbin.pc_txch.params",
                    detail: format!("negative parameter node offset {cur}"),
                });
            }
            if visited.len() >= MAX_TXCH_PARAM_NODES {
                return Err(FormatError::BoundsOverflow {
                    context: "swatchbin.pc_txch.params",
                    detail: format!("parameter chain exceeded safety cap {MAX_TXCH_PARAM_NODES}"),
                });
            }
            let cur_usize = cur as usize;
            if visited.contains(&cur_usize) {
                return Err(FormatError::CorruptArchive {
                    context: "swatchbin.pc_txch.params",
                    detail: format!("cyclic TXCH parameter offset detected at {cur_usize}"),
                });
            }
            visited.push(cur_usize);

            let node_bytes = reader.slice_at(cur_usize, 8, "swatchbin.pc_txch.param_node")?;
            let next_offset =
                i32::from_le_bytes([node_bytes[0], node_bytes[1], node_bytes[2], node_bytes[3]]);
            let value =
                u32::from_le_bytes([node_bytes[4], node_bytes[5], node_bytes[6], node_bytes[7]]);
            params.push(value);

            if next_offset < -1 {
                return Err(FormatError::CorruptArchive {
                    context: "swatchbin.pc_txch.params",
                    detail: format!("invalid next parameter offset {next_offset}"),
                });
            }
            cur = next_offset;
        }
    } else if offset1 < -1 {
        return Err(FormatError::CorruptArchive {
            context: "swatchbin.pc_txch.offset1",
            detail: format!("invalid initial parameter offset {offset1}"),
        });
    }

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
    let mut reader = ByteReader::new(bytes);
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

    // Verify declared payload fits within input buffer.
    let _ = reader.read_bytes(payload_size, "swatchbin.direct_txcb.payload")?;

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
        Some(10) => {
            if srgb {
                DxgiFormat::R8G8B8A8UnormSrgb
            } else {
                DxgiFormat::R8G8B8A8Unorm
            }
        }
        Some(11) => {
            if srgb {
                DxgiFormat::B8G8R8A8UnormSrgb
            } else {
                DxgiFormat::B8G8R8A8Unorm
            }
        }
        Some(12) => DxgiFormat::R10G10B10A2Unorm,
        Some(13) => DxgiFormat::R16G16B16A16Float,
        Some(14) => DxgiFormat::R16G16B16A16Unorm,
        Some(15) => DxgiFormat::R32G32B32A32Float,
        Some(16) => DxgiFormat::R8Unorm,
        Some(17) => DxgiFormat::A8Unorm,
        Some(raw) => DxgiFormat::from_u32(raw),
        None => DxgiFormat::Unknown(0),
    }
}

fn dxgi_to_forzatech_encoding(fmt: DxgiFormat) -> (u32, u32) {
    let color_profile = u32::from(fmt.is_srgb());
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
        DxgiFormat::R8G8B8A8Unorm | DxgiFormat::R8G8B8A8UnormSrgb => 10,
        DxgiFormat::B8G8R8A8Unorm | DxgiFormat::B8G8R8A8UnormSrgb => 11,
        DxgiFormat::R10G10B10A2Unorm => 12,
        DxgiFormat::R16G16B16A16Float => 13,
        DxgiFormat::R16G16B16A16Unorm => 14,
        DxgiFormat::R32G32B32A32Float => 15,
        DxgiFormat::R8Unorm => 16,
        DxgiFormat::A8Unorm => 17,
        DxgiFormat::Unknown(raw) => raw,
    };
    (encoding, color_profile)
}

/// Builds a valid PC `'Grub'` `.swatchbin` (`TXCB` v0 + `TXCH` metadata) buffer.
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

    let (encoding, color_profile) = dxgi_to_forzatech_encoding(spec.dxgi_format);
    let mut txch = Vec::with_capacity(60);
    // offset1 points to param node at byte 52; offset2 = -1
    txch.extend_from_slice(&52i32.to_le_bytes());
    txch.extend_from_slice(&(-1i32).to_le_bytes());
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
    // Param node 0 at offset 52: next_offset = -1, value = encoding
    txch.extend_from_slice(&(-1i32).to_le_bytes());
    txch.extend_from_slice(&encoding.to_le_bytes());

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

    let (encoding, color_profile) = dxgi_to_forzatech_encoding(spec.dxgi_format);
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
