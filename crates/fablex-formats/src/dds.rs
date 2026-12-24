//! Pure-Rust, zero-`unsafe` Microsoft DirectDraw Surface (`.dds`, legacy FourCC/bitmask and
//! `DX10` extended header) reader, writer, mip-chain byte calculator, and D3D12 texture linter.
//!
//! Enables zero-external-tool authoring workflows between standard texture tools (Photoshop,
//! Substance Painter, GIMP, Paint.NET, Intel/NVIDIA DDS exporters) and ForzaTech `.swatchbin` /
//! `.pb` containers.

use serde::{Deserialize, Serialize};

use crate::error::FormatError;
use crate::reader::ByteReader;
use crate::swatchbin::{
    encode_direct_txcb, encode_swatchbin_grub_durango, encode_swatchbin_grub_pc,
    extract_swatchbin_payload, DxgiFormat, SwatchBinSpec, SwatchBinSummary, SwatchContainerKind,
    MAX_TEXTURE_DIMENSION,
};

/// 4-byte `.dds` file magic (`b"DDS "`).
pub const DDS_MAGIC: [u8; 4] = *b"DDS ";

const DDS_HEADER_SIZE: u32 = 124;
const DDS_PIXELFORMAT_SIZE: u32 = 32;

const DDSD_CAPS: u32 = 0x1;
const DDSD_HEIGHT: u32 = 0x2;
const DDSD_WIDTH: u32 = 0x4;
const DDSD_PITCH: u32 = 0x8;
const DDSD_PIXELFORMAT: u32 = 0x1000;
const DDSD_MIPMAPCOUNT: u32 = 0x20000;
const DDSD_LINEARSIZE: u32 = 0x80000;
const DDSD_DEPTH: u32 = 0x800000;

const DDPF_ALPHAPIXELS: u32 = 0x1;
const DDPF_ALPHA: u32 = 0x2;
const DDPF_FOURCC: u32 = 0x4;
const DDPF_RGB: u32 = 0x40;
const DDPF_LUMINANCE: u32 = 0x20000;

const DDSCAPS_COMPLEX: u32 = 0x8;
const DDSCAPS_TEXTURE: u32 = 0x1000;
const DDSCAPS_MIPMAP: u32 = 0x400000;

const DDSCAPS2_CUBEMAP: u32 = 0x200;
const DDSCAPS2_CUBEMAP_ALLFACES: u32 = 0xFE00;
const DDSCAPS2_VOLUME: u32 = 0x200000;

const D3D10_RESOURCE_DIMENSION_TEXTURE2D: u32 = 3;
const D3D10_RESOURCE_DIMENSION_TEXTURE3D: u32 = 4;
const DDS_RESOURCE_MISC_TEXTURECUBE: u32 = 0x4;

/// Target `.swatchbin` / `.pb` container layout when compiling a `.dds` texture.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwatchOutputContainer {
    /// ForzaTech PC `'Grub'` v1.1 bundle with `TXCB` v0.0 + `TXCH` metadata (default).
    #[default]
    GrubPc,
    /// ForzaTech Durango `'Grub'` v1.1 bundle with `TXCB` v2.0 + compact `TXCH` metadata.
    GrubDurango,
    /// Direct `TXCB` v1 header + raw mip payload (also used for standalone `.pb` fixtures).
    DirectTxcb,
}

impl SwatchOutputContainer {
    /// Canonical CLI flag spelling (`"grub-pc"`, `"grub-durango"`, `"direct-txcb"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GrubPc => "grub-pc",
            Self::GrubDurango => "grub-durango",
            Self::DirectTxcb => "direct-txcb",
        }
    }
}

/// Parsed `.dds` header summary and borrowed pixel/mip payload slice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DdsTexture<'a> {
    /// Serializable metadata summary for this DDS file.
    pub summary: DdsSummary,
    /// Raw mip-chain / slice pixel payload following the 128-byte (or 148-byte `DX10`) header.
    pub payload: &'a [u8],
}

/// Serializable inspection summary for a `.dds` texture file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DdsSummary {
    /// Whether the file carried an extended 20-byte `DX10` header (`DDS_HEADER_DXT10`).
    pub has_dx10_header: bool,
    /// Base mip width in texels.
    pub width: u32,
    /// Base mip height in texels.
    pub height: u32,
    /// Base mip depth in slices (`1` for 2D / cubemap textures).
    pub depth: u32,
    /// Mipmap level count (`>= 1`).
    pub mip_count: u16,
    /// Total 2D slices (`6 * cube_count` for cubemaps, `1` for a single 2D texture).
    pub array_size: u16,
    /// Resolved Microsoft `DXGI_FORMAT`.
    pub dxgi_format: DxgiFormat,
    /// `true` if the texture is a 6-face cubemap (or cubemap array).
    pub is_cubemap: bool,
    /// Byte length of the pixel payload following the header.
    pub payload_size: usize,
    /// Expected exact mip-chain byte length for known formats, when computable.
    pub expected_payload_size: Option<usize>,
    /// Total `.dds` input length in bytes.
    pub total_bytes: usize,
}

impl DdsSummary {
    /// Converts this DDS header summary into a [`SwatchBinSpec`] for encoding.
    #[must_use]
    pub fn to_swatchbin_spec(&self, guid: Option<[u8; 16]>) -> SwatchBinSpec {
        SwatchBinSpec {
            width: self.width,
            height: self.height,
            depth: self.depth,
            mip_count: self.mip_count,
            array_size: self.array_size,
            dxgi_format: self.dxgi_format,
            is_cubemap: self.is_cubemap,
            guid,
        }
    }
}

/// Severity of a texture lint finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextureLintSeverity {
    /// Corrupt payload size or guaranteed D3D12 `CreateCommittedResource` rejection.
    Error,
    /// Likely authoring mistake (e.g., sRGB normal map or non-multiple-of-4 BC dimensions).
    Warning,
}

/// Structured finding emitted by [`lint_texture_summary`] and [`lint_dds_summary`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextureLintFinding {
    /// Stable rule slug (`"payload_size_mismatch"`, `"mip_count_overflow"`, `"bc_alignment"`, `"normal_map_srgb"`, `"cubemap_faces"`, `"unknown_dxgi_format"`).
    pub rule: &'static str,
    /// Severity of the issue.
    pub severity: TextureLintSeverity,
    /// Human-readable summary of what is wrong.
    pub message: String,
    /// Concrete remediation instruction for the texture author.
    pub fix: String,
}

/// Parses a standard 36-character hyphenated (or 32-character hex) GUID into ForzaTech's
/// little-endian Microsoft mixed-endian 16-byte GUID representation (matching `format_guid`).
pub fn parse_guid_str(raw: &str) -> Result<[u8; 16], FormatError> {
    let trimmed = raw
        .trim()
        .trim_start_matches('{')
        .trim_end_matches('}')
        .trim();
    let hex_only: String = trimmed.chars().filter(|&c| c != '-').collect();
    if hex_only.len() != 32 || !hex_only.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(FormatError::CorruptArchive {
            context: "swatchbin.guid",
            detail: format!(
                "invalid GUID '{raw}': expected 32 hex digits (xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx)"
            ),
        });
    }
    let parse_byte =
        |idx: usize| -> u8 { u8::from_str_radix(&hex_only[idx * 2..idx * 2 + 2], 16).unwrap_or(0) };
    let mut big = [0u8; 16];
    for (i, slot) in big.iter_mut().enumerate() {
        *slot = parse_byte(i);
    }
    // Convert RFC 4122 display order into Microsoft mixed-endian wire bytes (`Data1` u32 LE,
    // `Data2` u16 LE, `Data3` u16 LE, `Data4` 8 bytes verbatim), inverse of `reader::format_guid`.
    Ok([
        big[3], big[2], big[1], big[0], big[5], big[4], big[7], big[6], big[8], big[9], big[10],
        big[11], big[12], big[13], big[14], big[15],
    ])
}

/// Returns `(block_dim, bytes_per_element)` for a known [`DxgiFormat`], or `None` for
/// [`DxgiFormat::Unknown`].
#[must_use]
pub const fn dxgi_layout_metrics(fmt: DxgiFormat) -> Option<(u32, usize)> {
    match fmt {
        DxgiFormat::Bc1Unorm
        | DxgiFormat::Bc1UnormSrgb
        | DxgiFormat::Bc4Unorm
        | DxgiFormat::Bc4Snorm => Some((4, 8)),
        DxgiFormat::Bc2Unorm
        | DxgiFormat::Bc2UnormSrgb
        | DxgiFormat::Bc3Unorm
        | DxgiFormat::Bc3UnormSrgb
        | DxgiFormat::Bc5Unorm
        | DxgiFormat::Bc5Snorm
        | DxgiFormat::Bc6hUf16
        | DxgiFormat::Bc6hSf16
        | DxgiFormat::Bc7Unorm
        | DxgiFormat::Bc7UnormSrgb => Some((4, 16)),
        DxgiFormat::R8Unorm | DxgiFormat::A8Unorm => Some((1, 1)),
        DxgiFormat::R8G8B8A8Unorm
        | DxgiFormat::R8G8B8A8UnormSrgb
        | DxgiFormat::B8G8R8A8Unorm
        | DxgiFormat::B8G8R8A8UnormSrgb
        | DxgiFormat::R10G10B10A2Unorm => Some((1, 4)),
        DxgiFormat::R16G16B16A16Float | DxgiFormat::R16G16B16A16Unorm => Some((1, 8)),
        DxgiFormat::R32G32B32A32Float => Some((1, 16)),
        DxgiFormat::Unknown(_) => None,
    }
}

/// Maximum valid mipmap chain length (`1 + floor(log2(max(width, height, depth)))`) allowed by D3D12.
#[must_use]
pub fn max_valid_mip_levels(width: u32, height: u32, depth: u32) -> u16 {
    let max_dim = width.max(height).max(depth).max(1);
    (32 - max_dim.leading_zeros()) as u16
}

/// Computes the exact expected raw mip-chain byte size across all array/cubemap slices and mip levels
/// for a known [`DxgiFormat`]. Returns `Ok(None)` for [`DxgiFormat::Unknown`].
pub fn expected_texture_payload_bytes(
    width: u32,
    height: u32,
    depth: u32,
    mip_count: u16,
    array_size: u16,
    fmt: DxgiFormat,
) -> Result<Option<usize>, FormatError> {
    let Some((block_dim, unit_bytes)) = dxgi_layout_metrics(fmt) else {
        return Ok(None);
    };
    if width == 0 || height == 0 || depth == 0 || mip_count == 0 || array_size == 0 {
        return Err(FormatError::BoundsOverflow {
            context: "dds.payload_calc",
            detail: "texture dimensions, mip_count, and array_size must be >= 1".to_owned(),
        });
    }

    let mut per_slice_bytes = 0usize;
    let mut mip_w = width;
    let mut mip_h = height;
    let mut mip_d = depth;

    for _ in 0..mip_count {
        let units_x = if block_dim == 4 {
            mip_w.div_ceil(4).max(1) as usize
        } else {
            mip_w.max(1) as usize
        };
        let units_y = if block_dim == 4 {
            mip_h.div_ceil(4).max(1) as usize
        } else {
            mip_h.max(1) as usize
        };
        let slice_z = mip_d.max(1) as usize;
        let level_bytes = units_x
            .checked_mul(units_y)
            .and_then(|n| n.checked_mul(unit_bytes))
            .and_then(|n| n.checked_mul(slice_z))
            .ok_or_else(|| FormatError::BoundsOverflow {
                context: "dds.payload_calc.mip",
                detail: "mip byte size overflowed usize".to_owned(),
            })?;
        per_slice_bytes = per_slice_bytes.checked_add(level_bytes).ok_or_else(|| {
            FormatError::BoundsOverflow {
                context: "dds.payload_calc.chain",
                detail: "cumulative mip-chain byte size overflowed usize".to_owned(),
            }
        })?;
        mip_w = (mip_w >> 1).max(1);
        mip_h = (mip_h >> 1).max(1);
        mip_d = (mip_d >> 1).max(1);
    }

    let total = per_slice_bytes
        .checked_mul(usize::from(array_size))
        .ok_or_else(|| FormatError::BoundsOverflow {
            context: "dds.payload_calc.slices",
            detail: "array slice byte size overflowed usize".to_owned(),
        })?;
    Ok(Some(total))
}

/// Parses an in-memory Microsoft `.dds` texture buffer (both legacy FourCC/bitmask and `DX10` extended headers).
pub fn parse_dds(bytes: &[u8]) -> Result<DdsTexture<'_>, FormatError> {
    if bytes.len() < 4 {
        return Err(FormatError::Truncated {
            context: "dds.magic",
            offset: 0,
            needed: 4,
            available: bytes.len(),
        });
    }
    let mut reader = ByteReader::new(bytes);
    let magic = reader.read_array::<4>("dds.magic")?;
    if magic != DDS_MAGIC {
        return Err(FormatError::InvalidMagic {
            format: "dds",
            expected: "b\"DDS \"",
            found: magic.to_vec(),
        });
    }

    let hdr_size = reader.read_u32_le("dds.header.size")?;
    if hdr_size != DDS_HEADER_SIZE {
        return Err(FormatError::CorruptArchive {
            context: "dds.header.size",
            detail: format!("expected 124-byte DDS_HEADER, found {hdr_size}"),
        });
    }
    let flags = reader.read_u32_le("dds.header.flags")?;
    let height = reader.read_u32_le("dds.header.height")?;
    let width = reader.read_u32_le("dds.header.width")?;
    let _pitch_or_linear = reader.read_u32_le("dds.header.pitch_or_linear_size")?;
    let raw_depth = reader.read_u32_le("dds.header.depth")?;
    let raw_mips = reader.read_u32_le("dds.header.mip_map_count")?;
    reader.skip(44, "dds.header.reserved1")?;

    // DDS_PIXELFORMAT (32 bytes at offset 76)
    let pf_size = reader.read_u32_le("dds.pf.size")?;
    if pf_size != DDS_PIXELFORMAT_SIZE {
        return Err(FormatError::CorruptArchive {
            context: "dds.pf.size",
            detail: format!("expected 32-byte DDS_PIXELFORMAT, found {pf_size}"),
        });
    }
    let pf_flags = reader.read_u32_le("dds.pf.flags")?;
    let pf_fourcc = reader.read_array::<4>("dds.pf.fourcc")?;
    let pf_rgb_bit_count = reader.read_u32_le("dds.pf.rgb_bit_count")?;
    let pf_r_mask = reader.read_u32_le("dds.pf.r_mask")?;
    let pf_g_mask = reader.read_u32_le("dds.pf.g_mask")?;
    let pf_b_mask = reader.read_u32_le("dds.pf.b_mask")?;
    let pf_a_mask = reader.read_u32_le("dds.pf.a_mask")?;

    let caps = reader.read_u32_le("dds.header.caps")?;
    let caps2 = reader.read_u32_le("dds.header.caps2")?;
    reader.skip(12, "dds.header.caps3_4_reserved2")?;
    debug_assert_eq!(reader.position(), 128);

    if width == 0 || height == 0 || width > MAX_TEXTURE_DIMENSION || height > MAX_TEXTURE_DIMENSION
    {
        return Err(FormatError::BoundsOverflow {
            context: "dds.dimensions",
            detail: format!(
                "invalid DDS dimensions {width}x{height} (allowed 1..={MAX_TEXTURE_DIMENSION})"
            ),
        });
    }

    // DirectXTex reads `mipMapCount` whatever the flags say, and some exporters store a mip
    // count without setting DDSD_MIPMAPCOUNT. Trust it when either mip flag is set; otherwise
    // it is upgraded below when the payload holds the whole chain.
    let mips_flagged = (flags & DDSD_MIPMAPCOUNT) != 0 || (caps & DDSCAPS_MIPMAP) != 0;
    let mip_count_u32 = if mips_flagged && raw_mips > 0 {
        raw_mips
    } else {
        1
    };
    let mut mip_count = u16::try_from(mip_count_u32).map_err(|_| FormatError::BoundsOverflow {
        context: "dds.mip_count",
        detail: format!("mip_count {mip_count_u32} exceeds u16::MAX"),
    })?;

    let is_volume_flag = (flags & DDSD_DEPTH) != 0 || (caps2 & DDSCAPS2_VOLUME) != 0;
    let mut depth = if is_volume_flag && raw_depth > 0 {
        raw_depth
    } else {
        1
    };
    let mut is_cubemap = (caps2 & DDSCAPS2_CUBEMAP) != 0;
    let mut array_size: u16 = if is_cubemap { 6 } else { 1 };
    let mut has_dx10_header = false;

    let dxgi_format = if (pf_flags & DDPF_FOURCC) != 0 && pf_fourcc == *b"DX10" {
        has_dx10_header = true;
        let dxgi_raw = reader.read_u32_le("dds.dx10.dxgi_format")?;
        let resource_dim = reader.read_u32_le("dds.dx10.resource_dimension")?;
        let misc_flag = reader.read_u32_le("dds.dx10.misc_flag")?;
        let dx10_array_size = reader.read_u32_le("dds.dx10.array_size")?;
        let _misc_flags2 = reader.read_u32_le("dds.dx10.misc_flags2")?;

        if dx10_array_size == 0 {
            return Err(FormatError::BoundsOverflow {
                context: "dds.dx10.array_size",
                detail: "DX10 array_size must be >= 1".to_owned(),
            });
        }
        if resource_dim == D3D10_RESOURCE_DIMENSION_TEXTURE3D {
            if dx10_array_size != 1 {
                return Err(FormatError::CorruptArchive {
                    context: "dds.dx10.texture3d",
                    detail: "3D volume DDS textures must have DX10 array_size == 1".to_owned(),
                });
            }
            depth = raw_depth.max(1);
            array_size = 1;
            is_cubemap = false;
        } else {
            let cube = (misc_flag & DDS_RESOURCE_MISC_TEXTURECUBE) != 0 || is_cubemap;
            is_cubemap = cube;
            let slices_u32 = if cube {
                dx10_array_size
                    .checked_mul(6)
                    .ok_or_else(|| FormatError::BoundsOverflow {
                        context: "dds.dx10.cubemap_slices",
                        detail: "cubemap array_size * 6 overflowed u32".to_owned(),
                    })?
            } else {
                dx10_array_size
            };
            array_size = u16::try_from(slices_u32).map_err(|_| FormatError::BoundsOverflow {
                context: "dds.dx10.array_size",
                detail: format!("total slice count {slices_u32} exceeds u16::MAX"),
            })?;
            depth = 1;
        }
        DxgiFormat::from_u32(dxgi_raw)
    } else {
        resolve_legacy_pixel_format(
            pf_flags,
            pf_fourcc,
            pf_rgb_bit_count,
            pf_r_mask,
            pf_g_mask,
            pf_b_mask,
            pf_a_mask,
        )?
    };

    let payload = &bytes[reader.position()..];
    if !mips_flagged && raw_mips > 1 {
        if let Ok(raw_mip_u16) = u16::try_from(raw_mips) {
            let full_chain = expected_texture_payload_bytes(
                width,
                height,
                depth,
                raw_mip_u16,
                array_size,
                dxgi_format,
            )
            .ok()
            .flatten();
            if full_chain.is_some_and(|need| payload.len() >= need) {
                mip_count = raw_mip_u16;
            }
        }
    }
    let expected =
        expected_texture_payload_bytes(width, height, depth, mip_count, array_size, dxgi_format)?;
    if let Some(need) = expected {
        if payload.len() < need {
            return Err(FormatError::Truncated {
                context: "dds.payload",
                offset: reader.position(),
                needed: need,
                available: payload.len(),
            });
        }
    }

    let summary = DdsSummary {
        has_dx10_header,
        width,
        height,
        depth,
        mip_count,
        array_size,
        dxgi_format,
        is_cubemap,
        payload_size: payload.len(),
        expected_payload_size: expected,
        total_bytes: bytes.len(),
    };
    Ok(DdsTexture { summary, payload })
}

fn resolve_legacy_pixel_format(
    pf_flags: u32,
    fourcc: [u8; 4],
    bit_count: u32,
    r_mask: u32,
    g_mask: u32,
    b_mask: u32,
    a_mask: u32,
) -> Result<DxgiFormat, FormatError> {
    if (pf_flags & DDPF_FOURCC) != 0 {
        return match &fourcc {
            b"DXT1" => Ok(DxgiFormat::Bc1Unorm),
            b"DXT2" | b"DXT3" => Ok(DxgiFormat::Bc2Unorm),
            b"DXT4" | b"DXT5" => Ok(DxgiFormat::Bc3Unorm),
            b"ATI1" | b"BC4U" => Ok(DxgiFormat::Bc4Unorm),
            b"BC4S" => Ok(DxgiFormat::Bc4Snorm),
            b"ATI2" | b"BC5U" => Ok(DxgiFormat::Bc5Unorm),
            b"BC5S" => Ok(DxgiFormat::Bc5Snorm),
            _ => match u32::from_le_bytes(fourcc) {
                36 => Ok(DxgiFormat::R16G16B16A16Unorm),
                113 => Ok(DxgiFormat::R16G16B16A16Float),
                116 => Ok(DxgiFormat::R32G32B32A32Float),
                other => Err(FormatError::UnsupportedVersion {
                    format: "dds.fourcc",
                    version: format!("{:?} (0x{other:08x})", String::from_utf8_lossy(&fourcc)),
                }),
            },
        };
    }

    if (pf_flags & DDPF_RGB) != 0 && bit_count == 32 {
        if r_mask == 0x0000_00FF
            && g_mask == 0x0000_FF00
            && b_mask == 0x00FF_0000
            && (a_mask == 0xFF00_0000 || (pf_flags & DDPF_ALPHAPIXELS) == 0)
        {
            return Ok(DxgiFormat::R8G8B8A8Unorm);
        }
        if r_mask == 0x00FF_0000
            && g_mask == 0x0000_FF00
            && b_mask == 0x0000_00FF
            && (a_mask == 0xFF00_0000 || (pf_flags & DDPF_ALPHAPIXELS) == 0)
        {
            return Ok(DxgiFormat::B8G8R8A8Unorm);
        }
        if r_mask == 0x0000_03FF && g_mask == 0x000F_FC00 && b_mask == 0x3FF0_0000 {
            return Ok(DxgiFormat::R10G10B10A2Unorm);
        }
        if r_mask == 0x3FF0_0000 && g_mask == 0x000F_FC00 && b_mask == 0x0000_03FF {
            return Ok(DxgiFormat::R10G10B10A2Unorm);
        }
    }

    if (pf_flags & DDPF_LUMINANCE) != 0 && bit_count == 8 && r_mask == 0xFF {
        return Ok(DxgiFormat::R8Unorm);
    }
    if (pf_flags & DDPF_ALPHA) != 0 && bit_count == 8 && a_mask == 0xFF {
        return Ok(DxgiFormat::A8Unorm);
    }

    Err(FormatError::UnsupportedVersion {
        format: "dds.pixel_format",
        version: format!(
            "flags=0x{pf_flags:x} bits={bit_count} masks=({r_mask:#x},{g_mask:#x},{b_mask:#x},{a_mask:#x})"
        ),
    })
}

/// Serializes a [`SwatchBinSpec`] and raw mip-chain `payload` into a standard `DX10` `.dds` buffer
/// (`148`-byte header + `payload`), preserving sRGB transfer curves, BC6H/BC7 formats, cubemaps,
/// texture arrays, and 3D volumes losslessly.
pub fn encode_dds(spec: &SwatchBinSpec, payload: &[u8]) -> Result<Vec<u8>, FormatError> {
    if spec.width == 0
        || spec.height == 0
        || spec.depth == 0
        || spec.mip_count == 0
        || spec.array_size == 0
        || spec.width > MAX_TEXTURE_DIMENSION
        || spec.height > MAX_TEXTURE_DIMENSION
    {
        return Err(FormatError::BoundsOverflow {
            context: "dds.encode.dimensions",
            detail: format!(
                "invalid texture spec ({}x{}x{}, mips={}, slices={})",
                spec.width, spec.height, spec.depth, spec.mip_count, spec.array_size
            ),
        });
    }
    if spec.is_cubemap && (!spec.array_size.is_multiple_of(6) || spec.depth != 1) {
        return Err(FormatError::CorruptArchive {
            context: "dds.encode.cubemap",
            detail: format!(
                "cubemap requires depth == 1 and array_size divisible by 6 (got depth={}, array_size={})",
                spec.depth, spec.array_size
            ),
        });
    }
    if spec.depth > 1 && spec.array_size != 1 {
        return Err(FormatError::CorruptArchive {
            context: "dds.encode.volume",
            detail: "3D volume textures must have array_size == 1".to_owned(),
        });
    }

    if let Some(expected) = expected_texture_payload_bytes(
        spec.width,
        spec.height,
        spec.depth,
        spec.mip_count,
        spec.array_size,
        spec.dxgi_format,
    )? {
        if payload.len() < expected {
            return Err(FormatError::Truncated {
                context: "dds.encode.payload",
                offset: 0,
                needed: expected,
                available: payload.len(),
            });
        }
    }

    let mut flags = DDSD_CAPS | DDSD_HEIGHT | DDSD_WIDTH | DDSD_PIXELFORMAT;
    if spec.mip_count > 1 {
        flags |= DDSD_MIPMAPCOUNT;
    }
    if spec.depth > 1 {
        flags |= DDSD_DEPTH;
    }

    let pitch_or_linear = match dxgi_layout_metrics(spec.dxgi_format) {
        Some((4, block_bytes)) => {
            flags |= DDSD_LINEARSIZE;
            let bx = spec.width.div_ceil(4).max(1) as u64;
            let by = spec.height.div_ceil(4).max(1) as u64;
            u32::try_from(bx * by * (block_bytes as u64)).unwrap_or(u32::MAX)
        }
        Some((1, bpp)) => {
            flags |= DDSD_PITCH;
            u32::try_from((spec.width as u64) * (bpp as u64)).unwrap_or(u32::MAX)
        }
        _ => 0,
    };

    let mut caps = DDSCAPS_TEXTURE;
    if spec.mip_count > 1 || spec.is_cubemap || spec.array_size > 1 || spec.depth > 1 {
        caps |= DDSCAPS_COMPLEX;
    }
    if spec.mip_count > 1 {
        caps |= DDSCAPS_MIPMAP;
    }
    let mut caps2 = 0u32;
    if spec.is_cubemap {
        caps2 |= DDSCAPS2_CUBEMAP | DDSCAPS2_CUBEMAP_ALLFACES;
    }
    if spec.depth > 1 {
        caps2 |= DDSCAPS2_VOLUME;
    }

    let (resource_dim, misc_flag, dx10_array_size) = if spec.depth > 1 {
        (D3D10_RESOURCE_DIMENSION_TEXTURE3D, 0u32, 1u32)
    } else if spec.is_cubemap {
        (
            D3D10_RESOURCE_DIMENSION_TEXTURE2D,
            DDS_RESOURCE_MISC_TEXTURECUBE,
            u32::from(spec.array_size / 6),
        )
    } else {
        (
            D3D10_RESOURCE_DIMENSION_TEXTURE2D,
            0u32,
            u32::from(spec.array_size),
        )
    };

    let mut out = Vec::with_capacity(148 + payload.len());
    out.extend_from_slice(&DDS_MAGIC);
    out.extend_from_slice(&DDS_HEADER_SIZE.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&spec.height.to_le_bytes());
    out.extend_from_slice(&spec.width.to_le_bytes());
    out.extend_from_slice(&pitch_or_linear.to_le_bytes());
    out.extend_from_slice(&spec.depth.to_le_bytes());
    out.extend_from_slice(&u32::from(spec.mip_count).to_le_bytes());
    out.extend_from_slice(&[0u8; 44]); // dwReserved1[11]

    // DDS_PIXELFORMAT (FourCC = "DX10")
    out.extend_from_slice(&DDS_PIXELFORMAT_SIZE.to_le_bytes());
    out.extend_from_slice(&DDPF_FOURCC.to_le_bytes());
    out.extend_from_slice(b"DX10");
    out.extend_from_slice(&[0u8; 20]); // RGBBitCount + 4 masks

    out.extend_from_slice(&caps.to_le_bytes());
    out.extend_from_slice(&caps2.to_le_bytes());
    out.extend_from_slice(&[0u8; 12]); // caps3, caps4, reserved2
    debug_assert_eq!(out.len(), 128);

    // DDS_HEADER_DXT10 (20 bytes)
    out.extend_from_slice(&spec.dxgi_format.to_u32().to_le_bytes());
    out.extend_from_slice(&resource_dim.to_le_bytes());
    out.extend_from_slice(&misc_flag.to_le_bytes());
    out.extend_from_slice(&dx10_array_size.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // miscFlags2
    debug_assert_eq!(out.len(), 148);

    out.extend_from_slice(payload);
    Ok(out)
}

/// Compiles a `.dds` texture buffer directly into a ForzaTech `.swatchbin` / `.pb` container.
///
/// When `srgb_override` is `Some(true)` or `Some(false)`, overrides the transfer curve of
/// sRGB-capable formats (`BC1`, `BC2`, `BC3`, `BC7`, `RGBA8`, `BGRA8`).
pub fn compile_dds_to_swatchbin(
    dds_bytes: &[u8],
    container: SwatchOutputContainer,
    guid: Option<[u8; 16]>,
    srgb_override: Option<bool>,
) -> Result<(SwatchBinSummary, Vec<u8>), FormatError> {
    let parsed = parse_dds(dds_bytes)?;
    let mut spec = parsed.summary.to_swatchbin_spec(guid);
    if let Some(srgb) = srgb_override {
        spec.dxgi_format = spec.dxgi_format.with_srgb(srgb);
    }
    let payload_slice = match parsed.summary.expected_payload_size {
        Some(exact) => &parsed.payload[..exact],
        None => parsed.payload,
    };
    if container == SwatchOutputContainer::GrubPc && spec.depth > 1 && spec.mip_count > 1 {
        return Err(FormatError::UnsupportedVersion {
            format: "swatchbin",
            version: "volume texture with mipmaps: the engine keeps the full depth in every mip, a DDS file does not. Save the volume without mipmaps".to_owned(),
        });
    }
    let encoded = match container {
        SwatchOutputContainer::GrubPc => encode_swatchbin_grub_pc(&spec, payload_slice)?,
        SwatchOutputContainer::GrubDurango => encode_swatchbin_grub_durango(&spec, payload_slice)?,
        SwatchOutputContainer::DirectTxcb => encode_direct_txcb(&spec, payload_slice)?,
    };
    let is_pb = false;
    let summary = crate::swatchbin::parse_swatchbin(&encoded, is_pb)?;
    Ok((summary, encoded))
}

/// Extracts a ForzaTech `.swatchbin` or `.pb` buffer into a standard `DX10` `.dds` file.
pub fn unpack_swatchbin_to_dds(
    swatch_bytes: &[u8],
    is_pb_hint: bool,
) -> Result<(SwatchBinSummary, Vec<u8>), FormatError> {
    let (summary, payload) = extract_swatchbin_payload(swatch_bytes, is_pb_hint)?;
    let guid = summary
        .texture_guid
        .as_deref()
        .and_then(|g| parse_guid_str(g).ok());
    let mut spec = SwatchBinSpec {
        width: summary.width,
        height: summary.height,
        depth: summary.depth,
        mip_count: summary.mip_count,
        array_size: summary.array_size,
        dxgi_format: summary.dxgi_format,
        is_cubemap: summary.is_cubemap,
        guid,
    };
    let mut payload = payload;
    if full_depth_mips(&summary) {
        // A DDS file cannot hold such mips, so only the largest is written.
        spec.mip_count = 1;
        let largest = expected_texture_payload_bytes(
            spec.width,
            spec.height,
            spec.depth,
            1,
            1,
            spec.dxgi_format,
        )?;
        payload = largest.and_then(|n| payload.get(..n)).unwrap_or(payload);
    }
    let full_chain = expected_texture_payload_bytes(
        spec.width,
        spec.height,
        spec.depth,
        spec.mip_count,
        spec.array_size,
        spec.dxgi_format,
    )?;
    if let Some(need) = full_chain {
        if payload.len() < need {
            // Shipped textures are often streaming stubs: the base container holds only the
            // smallest (tail) mips and the high-resolution levels live in a streaming archive.
            // Write a DDS of the mips that are present when the payload is exactly such a tail.
            spec = streaming_tail_spec(&spec, payload.len())?.ok_or(FormatError::Truncated {
                context: "swatchbin.unpack.streaming_stub",
                offset: 0,
                needed: need,
                available: payload.len(),
            })?;
        }
    }
    let dds = encode_dds(&spec, payload)?;
    Ok((summary, dds))
}

/// Whether the mips of a texture all keep the full depth, as in a PC volume texture.
fn full_depth_mips(summary: &SwatchBinSummary) -> bool {
    summary.container_kind == SwatchContainerKind::GrubPcTxch
        && summary.depth > 1
        && summary.mip_count > 1
}

/// For a payload shorter than the full mip chain, returns the spec of the largest tail of mips
/// (the smallest levels) whose size matches `payload_len` exactly, with the base dimensions of
/// the first mip present. Returns `None` when no tail matches.
fn streaming_tail_spec(
    spec: &SwatchBinSpec,
    payload_len: usize,
) -> Result<Option<SwatchBinSpec>, FormatError> {
    for kept in (1..spec.mip_count).rev() {
        let first = u32::from(spec.mip_count - kept);
        let level = |dim: u32| dim.checked_shr(first).unwrap_or(0).max(1);
        let (w, h, d) = (level(spec.width), level(spec.height), level(spec.depth));
        if let Some(size) =
            expected_texture_payload_bytes(w, h, d, kept, spec.array_size, spec.dxgi_format)?
        {
            if size == payload_len {
                return Ok(Some(SwatchBinSpec {
                    width: w,
                    height: h,
                    depth: d,
                    mip_count: kept,
                    ..spec.clone()
                }));
            }
        }
    }
    Ok(None)
}

fn looks_like_normal_map_path(path_hint: &str) -> bool {
    let file_name = path_hint
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path_hint)
        .to_ascii_lowercase();
    let stem = file_name
        .split_once('.')
        .map_or(file_name.as_str(), |(s, _)| s);
    stem.ends_with("_normal")
        || stem.ends_with("_normals")
        || stem.ends_with("_nrm")
        || stem.ends_with("_norm")
        || stem.ends_with("_ddn")
        || stem.contains("_normal_")
        || stem.contains("_nrm_")
}

/// Runs D3D12 / ForzaTech texture safety and authoring lint rules against a [`SwatchBinSummary`].
///
/// Note: ForzaTech ships streaming `.swatchbin` headers whose small base container only stores
/// low-resolution tail mips while high-res mips live in streaming `.zip`/`.minizip` chunks; set
/// `require_full_mip_payload = true` when checking newly authored standalone `.dds` / packed mod
/// textures, and `false` when inspecting partial streaming stubs.
#[must_use]
pub fn lint_texture_summary(
    summary: &SwatchBinSummary,
    path_hint: Option<&str>,
    require_full_mip_payload: bool,
) -> Vec<TextureLintFinding> {
    lint_texture_common(
        summary.width,
        summary.height,
        summary.depth,
        summary.mip_count,
        summary.array_size,
        summary.dxgi_format,
        summary.is_cubemap,
        summary.payload_size,
        path_hint,
        // The size check knows the mips of a DDS file only.
        require_full_mip_payload && !full_depth_mips(summary),
    )
}

/// Runs D3D12 / ForzaTech texture safety and authoring lint rules against a [`DdsSummary`].
#[must_use]
pub fn lint_dds_summary(summary: &DdsSummary, path_hint: Option<&str>) -> Vec<TextureLintFinding> {
    lint_texture_common(
        summary.width,
        summary.height,
        summary.depth,
        summary.mip_count,
        summary.array_size,
        summary.dxgi_format,
        summary.is_cubemap,
        summary.payload_size,
        path_hint,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn lint_texture_common(
    width: u32,
    height: u32,
    depth: u32,
    mip_count: u16,
    array_size: u16,
    dxgi_format: DxgiFormat,
    is_cubemap: bool,
    payload_size: usize,
    path_hint: Option<&str>,
    require_full_mip_payload: bool,
) -> Vec<TextureLintFinding> {
    let mut out = Vec::new();

    if let DxgiFormat::Unknown(code) = dxgi_format {
        out.push(TextureLintFinding {
            rule: "unknown_dxgi_format",
            severity: TextureLintSeverity::Warning,
            message: format!("Texture uses unrecognized DXGI_FORMAT / Forza encoding ({code})"),
            fix: "Re-export the texture using BC7 (albedo/UI), BC5 (normal maps), BC4 (masks), BC6H (HDR), or RGBA8.".to_owned(),
        });
    }

    let max_mips = max_valid_mip_levels(width, height, depth);
    if mip_count > max_mips {
        out.push(TextureLintFinding {
            rule: "mip_count_overflow",
            severity: TextureLintSeverity::Error,
            message: format!(
                "Texture declares {mip_count} mip levels, exceeding the D3D12 maximum of {max_mips} for {width}x{height}x{depth}"
            ),
            fix: format!(
                "Regenerate mipmaps so mip_count is between 1 and {max_mips} (or export with 1 mip)."
            ),
        });
    }

    if is_cubemap && (!array_size.is_multiple_of(6) || depth != 1) {
        out.push(TextureLintFinding {
            rule: "cubemap_faces",
            severity: TextureLintSeverity::Error,
            message: format!(
                "Cubemap declares array_size={array_size} and depth={depth} (D3D12 requires depth=1 and a multiple of 6 faces)"
            ),
            fix: "Export all 6 cubemap faces (+X, -X, +Y, -Y, +Z, -Z) as a 2D cubemap.".to_owned(),
        });
    }

    if dxgi_format.is_block_compressed() && (!width.is_multiple_of(4) || !height.is_multiple_of(4))
    {
        out.push(TextureLintFinding {
            rule: "bc_alignment",
            severity: TextureLintSeverity::Error,
            message: format!(
                "Block-compressed texture ({dxgi_format:?}) has base dimensions {width}x{height} not divisible by 4, which D3D12 rejects"
            ),
            fix: "Resize the base texture so both width and height are multiples of 4 (for example 1024x1024 or 2048x2048), or use uncompressed R8G8B8A8.".to_owned(),
        });
    }

    if require_full_mip_payload {
        if let Ok(Some(expected)) =
            expected_texture_payload_bytes(width, height, depth, mip_count, array_size, dxgi_format)
        {
            if payload_size < expected {
                out.push(TextureLintFinding {
                    rule: "payload_size_mismatch",
                    severity: TextureLintSeverity::Error,
                    message: format!(
                        "Texture payload has {payload_size} bytes, shorter than the {expected} bytes required for {width}x{height} ({mip_count} mips, {array_size} slice(s), {dxgi_format:?})"
                    ),
                    fix: "Re-pack the texture with a complete mipmap chain (`fablex texture pack <file.dds>`).".to_owned(),
                });
            } else if payload_size > expected {
                out.push(TextureLintFinding {
                    rule: "payload_size_mismatch",
                    severity: TextureLintSeverity::Warning,
                    message: format!(
                        "Texture payload has {} trailing byte(s) beyond the {expected}-byte mip chain",
                        payload_size - expected
                    ),
                    fix: "Re-pack the texture with `fablex texture pack` to trim trailing padding.".to_owned(),
                });
            }
        }
    }

    if dxgi_format.is_srgb() && path_hint.is_some_and(looks_like_normal_map_path) {
        out.push(TextureLintFinding {
            rule: "normal_map_srgb",
            severity: TextureLintSeverity::Warning,
            message: format!(
                "Normal-map texture ({dxgi_format:?}) uses an sRGB gamma curve, which bends tangent-space lighting vectors"
            ),
            fix: "Re-export as linear BC5_UNORM (or pass `--linear` to `fablex texture pack`)."
                .to_owned(),
        });
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::format_guid;

    #[test]
    fn guid_parse_round_trips_mixed_endian_wire_bytes() {
        let raw = "00112233-4455-6677-8899-aabbccddeeff";
        let bytes = parse_guid_str(raw).unwrap();
        assert_eq!(format_guid(bytes), raw);
        let braced = "{00112233-4455-6677-8899-AABBCCDDEEFF}";
        assert_eq!(parse_guid_str(braced).unwrap(), bytes);
        assert!(parse_guid_str("not-a-guid").is_err());
    }

    #[test]
    fn dds_dx10_and_swatchbin_round_trip_across_all_three_containers() {
        // 8x8 BC7_UNORM_SRGB with 4 mip levels (8x8=4*16=64, 4x4=16, 2x2=16, 1x1=16 -> 112 bytes).
        let expected_bytes =
            expected_texture_payload_bytes(8, 8, 1, 4, 1, DxgiFormat::Bc7UnormSrgb)
                .unwrap()
                .unwrap();
        assert_eq!(expected_bytes, 112);
        let payload: Vec<u8> = (0..expected_bytes).map(|i| (i * 7 + 3) as u8).collect();
        let guid = parse_guid_str("12345678-9abc-def0-1122-334455667788").unwrap();
        let spec = SwatchBinSpec {
            width: 8,
            height: 8,
            depth: 1,
            mip_count: 4,
            array_size: 1,
            dxgi_format: DxgiFormat::Bc7UnormSrgb,
            is_cubemap: false,
            guid: Some(guid),
        };

        let dds = encode_dds(&spec, &payload).unwrap();
        let parsed_dds = parse_dds(&dds).unwrap();
        assert!(parsed_dds.summary.has_dx10_header);
        assert_eq!(parsed_dds.summary.dxgi_format, DxgiFormat::Bc7UnormSrgb);
        assert_eq!(parsed_dds.payload, payload.as_slice());
        assert!(lint_dds_summary(&parsed_dds.summary, Some("hero_albedo.dds")).is_empty());

        for container in [
            SwatchOutputContainer::GrubPc,
            SwatchOutputContainer::GrubDurango,
            SwatchOutputContainer::DirectTxcb,
        ] {
            let (sw_sum, sw_bytes) =
                compile_dds_to_swatchbin(&dds, container, Some(guid), None).unwrap();
            assert_eq!(sw_sum.width, 8);
            assert_eq!(sw_sum.height, 8);
            assert_eq!(sw_sum.mip_count, 4);
            assert_eq!(sw_sum.dxgi_format, DxgiFormat::Bc7UnormSrgb);
            assert_eq!(
                sw_sum.texture_guid.as_deref(),
                Some("12345678-9abc-def0-1122-334455667788")
            );

            let (unpacked_sum, round_dds) = unpack_swatchbin_to_dds(&sw_bytes, false).unwrap();
            assert_eq!(unpacked_sum.dxgi_format, DxgiFormat::Bc7UnormSrgb);
            let reparsed = parse_dds(&round_dds).unwrap();
            assert_eq!(reparsed.payload, payload.as_slice());
        }
    }

    #[test]
    fn legacy_dxt1_dxt5_ati2_and_cubemap_dds_parse_cleanly() {
        // Build a legacy DXT5 4x4 1-mip DDS (128-byte header + 16-byte BC3 block).
        let mut dds = Vec::with_capacity(144);
        dds.extend_from_slice(&DDS_MAGIC);
        dds.extend_from_slice(&124u32.to_le_bytes());
        dds.extend_from_slice(
            &(DDSD_CAPS | DDSD_HEIGHT | DDSD_WIDTH | DDSD_PIXELFORMAT).to_le_bytes(),
        );
        dds.extend_from_slice(&4u32.to_le_bytes()); // height
        dds.extend_from_slice(&4u32.to_le_bytes()); // width
        dds.extend_from_slice(&16u32.to_le_bytes()); // linear size
        dds.extend_from_slice(&0u32.to_le_bytes()); // depth
        dds.extend_from_slice(&1u32.to_le_bytes()); // mips
        dds.extend_from_slice(&[0u8; 44]);
        dds.extend_from_slice(&32u32.to_le_bytes());
        dds.extend_from_slice(&DDPF_FOURCC.to_le_bytes());
        dds.extend_from_slice(b"DXT5");
        dds.extend_from_slice(&[0u8; 20]);
        dds.extend_from_slice(&DDSCAPS_TEXTURE.to_le_bytes());
        dds.extend_from_slice(&[0u8; 16]);
        dds.extend_from_slice(&[0xAA; 16]);

        let parsed = parse_dds(&dds).unwrap();
        assert!(!parsed.summary.has_dx10_header);
        assert_eq!(parsed.summary.dxgi_format, DxgiFormat::Bc3Unorm);
        assert_eq!(parsed.payload.len(), 16);

        // Compile with `--srgb` override -> upgrades Bc3Unorm to Bc3UnormSrgb!
        let (sum, _) =
            compile_dds_to_swatchbin(&dds, SwatchOutputContainer::GrubPc, None, Some(true))
                .unwrap();
        assert_eq!(sum.dxgi_format, DxgiFormat::Bc3UnormSrgb);

        // Cubemap round-trip (6 faces of 4x4 BC1 = 6 * 8 = 48 bytes).
        let cube_spec = SwatchBinSpec {
            width: 4,
            height: 4,
            depth: 1,
            mip_count: 1,
            array_size: 6,
            dxgi_format: DxgiFormat::Bc1UnormSrgb,
            is_cubemap: true,
            guid: None,
        };
        let cube_payload = vec![0x55u8; 48];
        let cube_dds = encode_dds(&cube_spec, &cube_payload).unwrap();
        let cube_parsed = parse_dds(&cube_dds).unwrap();
        assert!(cube_parsed.summary.is_cubemap);
        assert_eq!(cube_parsed.summary.array_size, 6);
        assert_eq!(cube_parsed.payload.len(), 48);
    }

    #[test]
    fn linter_catches_bc_misalignment_mip_overflow_and_srgb_normal_map() {
        let bad_bc = SwatchBinSummary {
            container_kind: crate::swatchbin::SwatchContainerKind::GrubPcTxch,
            width: 1023,
            height: 1024,
            depth: 1,
            mip_count: 15,
            array_size: 1,
            dxgi_format: DxgiFormat::Bc7UnormSrgb,
            is_cubemap: false,
            texture_guid: None,
            txcb_version_major: 0,
            txcb_version_minor: 0,
            encoding_id: Some(9),
            transcoding_id: Some(0),
            color_profile: Some(1),
            payload_size: 64,
            total_bytes: 128,
        };
        let findings = lint_texture_summary(&bad_bc, Some("armor_plate_normal.swatchbin"), true);
        let rules: Vec<&str> = findings.iter().map(|f| f.rule).collect();
        assert!(rules.contains(&"bc_alignment"), "{findings:?}");
        assert!(rules.contains(&"mip_count_overflow"), "{findings:?}");
        assert!(rules.contains(&"payload_size_mismatch"), "{findings:?}");
        assert!(rules.contains(&"normal_map_srgb"), "{findings:?}");
    }

    fn bc7_spec(mips: u16) -> SwatchBinSpec {
        SwatchBinSpec {
            width: 8,
            height: 8,
            depth: 1,
            mip_count: mips,
            array_size: 1,
            dxgi_format: DxgiFormat::Bc7Unorm,
            is_cubemap: false,
            guid: None,
        }
    }

    #[test]
    fn mip_count_without_ddsd_flag_is_kept_when_payload_holds_the_chain() {
        // 8x8 BC7 with 4 mips: 64 + 16 + 16 + 16 bytes.
        let payload = vec![0xAB; 112];
        let mut dds = encode_dds(&bc7_spec(4), &payload).unwrap();
        // Clear DDSD_MIPMAPCOUNT (header flags, offset 8) and DDSCAPS_MIPMAP (caps, offset 108)
        // like some exporters do, leaving mipMapCount (offset 28) set.
        let flags = u32::from_le_bytes(dds[8..12].try_into().unwrap()) & !DDSD_MIPMAPCOUNT;
        dds[8..12].copy_from_slice(&flags.to_le_bytes());
        let caps = u32::from_le_bytes(dds[108..112].try_into().unwrap()) & !DDSCAPS_MIPMAP;
        dds[108..112].copy_from_slice(&caps.to_le_bytes());
        assert_eq!(u32::from_le_bytes(dds[28..32].try_into().unwrap()), 4);

        let parsed = parse_dds(&dds).unwrap();
        assert_eq!(parsed.summary.mip_count, 4);
        assert_eq!(parsed.summary.expected_payload_size, Some(112));
        let (sw, _) =
            compile_dds_to_swatchbin(&dds, SwatchOutputContainer::GrubPc, None, None).unwrap();
        assert_eq!(sw.mip_count, 4);
        assert_eq!(sw.payload_size, 112);
    }

    #[test]
    fn durango_container_refuses_volume_textures() {
        let spec = SwatchBinSpec {
            width: 4,
            height: 4,
            depth: 2,
            mip_count: 1,
            array_size: 1,
            dxgi_format: DxgiFormat::R8G8B8A8Unorm,
            is_cubemap: false,
            guid: None,
        };
        let dds = encode_dds(&spec, &[0u8; 128]).unwrap();
        assert!(
            compile_dds_to_swatchbin(&dds, SwatchOutputContainer::GrubDurango, None, None).is_err()
        );
        assert!(compile_dds_to_swatchbin(&dds, SwatchOutputContainer::GrubPc, None, None).is_ok());
    }

    #[test]
    fn volumes_with_mips_are_not_mixed_up_with_the_dds_layout() {
        // 4x4x4 RGBA8 with 2 mips. The engine keeps 4 layers in the second one, a DDS has 2.
        let spec = SwatchBinSpec {
            width: 4,
            height: 4,
            depth: 4,
            mip_count: 2,
            array_size: 1,
            dxgi_format: DxgiFormat::R8G8B8A8Unorm,
            is_cubemap: false,
            guid: None,
        };
        let mut payload = vec![1u8; 256];
        payload.extend([2u8; 64]);
        let packed = encode_swatchbin_grub_pc(&spec, &payload).unwrap();
        let (summary, dds) = unpack_swatchbin_to_dds(&packed, false).unwrap();
        assert!(lint_texture_summary(&summary, None, true).is_empty());
        let written = parse_dds(&dds).unwrap();
        assert_eq!((written.summary.depth, written.summary.mip_count), (4, 1));
        assert_eq!(written.payload, &payload[..256]);

        let dds = encode_dds(&spec, &payload[..256 + 32]).unwrap();
        let refused = compile_dds_to_swatchbin(&dds, SwatchOutputContainer::GrubPc, None, None);
        assert!(refused.unwrap_err().to_string().contains("without mipmaps"));
    }

    #[test]
    fn streaming_stub_unpacks_to_its_tail_mips() {
        // Header says 8x8 with 4 mips, but the payload holds only the 2 smallest (2x2, 1x1).
        let stub = encode_swatchbin_grub_pc(&bc7_spec(4), &[0x5A; 32]).unwrap();
        let (src, dds) = unpack_swatchbin_to_dds(&stub, false).unwrap();
        assert_eq!(src.mip_count, 4);
        let written = parse_dds(&dds).unwrap();
        assert_eq!(written.summary.width, 2);
        assert_eq!(written.summary.height, 2);
        assert_eq!(written.summary.mip_count, 2);
        assert_eq!(written.payload.len(), 32);

        // A short payload that is not a whole tail is still refused.
        let odd = encode_swatchbin_grub_pc(&bc7_spec(4), &[0x5A; 40]).unwrap();
        assert!(unpack_swatchbin_to_dds(&odd, false).is_err());
    }
}
