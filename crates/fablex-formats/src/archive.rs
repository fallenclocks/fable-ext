//! Pure-Rust ZIP (including ZIP64, Forza LZX method 21 and encrypted method 22) and `.minizip` (`PGZP`) inspectors,
//! plus bounded safe extraction for Store (`0`), Deflate (`8`), and Forza LZX (`21`, `XMemCompress` framing) ZIP entries.
//!
//! Inspection parses archive metadata directly from byte slices without attempting decompression
//! and without bundling any proprietary decryption keys. Extraction strictly rejects encrypted
//! entries (including method `22` TransformIT), enforces a streaming uncompressed byte cap, and
//! verifies CRC-32 and declared sizes.

use std::collections::HashSet;
use std::fs::File;
use std::io::{BufReader, Cursor, ErrorKind, Read, Seek};
use std::path::Path;

use serde::{Deserialize, Serialize};
use zip::result::ZipError;

use crate::error::FormatError;
use crate::reader::{checked_capacity, ByteReader};

/// ZIP Local File Header signature (`PK\x03\x04`).
pub const ZIP_LOCAL_HEADER_SIG: [u8; 4] = *b"PK\x03\x04";

/// ZIP Central Directory File Header signature (`PK\x01\x02`).
pub const ZIP_CD_HEADER_SIG: [u8; 4] = *b"PK\x01\x02";

/// ZIP End-of-Central-Directory signature (`PK\x05\x06`).
pub const ZIP_EOCD_SIG: [u8; 4] = *b"PK\x05\x06";

/// ZIP64 End-of-Central-Directory Locator signature (`PK\x06\x07`).
pub const ZIP64_EOCD_LOCATOR_SIG: [u8; 4] = *b"PK\x06\x07";

/// ZIP64 End-of-Central-Directory Record signature (`PK\x06\x06`).
pub const ZIP64_EOCD_RECORD_SIG: [u8; 4] = *b"PK\x06\x06";

/// ForzaTech `.minizip` magic (`b"PGZP"`).
pub const MINIZIP_MAGIC: [u8; 4] = *b"PGZP";

/// Maximum entries accepted in a single ZIP archive (OOM guard).
pub const MAX_ZIP_ENTRIES: usize = 1_000_000;

/// Maximum directory entries / folders / sub-chunks accepted in a `.minizip` container.
pub const MAX_MINIZIP_ENTRIES: usize = 1_000_000;

/// Default maximum uncompressed size permitted when extracting a single ZIP entry (`64 MiB`).
pub const DEFAULT_MAX_ZIP_ENTRY_BYTES: usize = 64 * 1024 * 1024;

/// Compression method recorded in a ZIP Central Directory entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ZipCompressionMethod {
    /// Uncompressed stored entry (`0`).
    Store,
    /// Standard DEFLATE (`8`).
    Deflate,
    /// Forza LZX stream (`21`), `XMemCompress` framing; decoded by [`crate::lzx`].
    ForzaLzx,
    /// Encrypted entry (`22`). In FH5 this is TransformIT-encrypted Deflate (per ForzaTools);
    /// the variant name predates that finding. FableExt never decrypts it.
    ForzaLzxEncrypted,
    /// LZ4 block (`31`), found in `.minizip` archives.
    Lz4,
    /// Any other ZIP compression method number preserved verbatim.
    Other(u16),
}

impl ZipCompressionMethod {
    /// Converts a raw 16-bit ZIP compression method identifier into [`ZipCompressionMethod`].
    pub fn from_u16(method: u16) -> Self {
        match method {
            0 => Self::Store,
            8 => Self::Deflate,
            21 => Self::ForzaLzx,
            22 => Self::ForzaLzxEncrypted,
            31 => Self::Lz4,
            other => Self::Other(other),
        }
    }

    /// Returns the raw 16-bit ZIP compression method identifier.
    pub fn to_u16(self) -> u16 {
        match self {
            Self::Store => 0,
            Self::Deflate => 8,
            Self::ForzaLzx => 21,
            Self::ForzaLzxEncrypted => 22,
            Self::Lz4 => 31,
            Self::Other(raw) => raw,
        }
    }
}

/// Metadata for a single entry read from a ZIP Central Directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZipEntryInfo {
    /// Entry filename / path inside the archive.
    pub name: String,
    /// Compression method (recognizing Store, Deflate, Forza LZX 21, Forza LZX Encrypted 22).
    pub compression_method: ZipCompressionMethod,
    /// Raw general-purpose bit flags field.
    pub general_purpose_flags: u16,
    /// `true` when bit `0x0001` (general-purpose encrypted flag) is set.
    pub is_flag_encrypted: bool,
    /// `true` when either bit `0x0001` is set OR `compression_method == ForzaLzxEncrypted`.
    pub is_encrypted: bool,
    /// CRC-32 checksum recorded in the Central Directory.
    pub crc32: u32,
    /// Compressed payload size in bytes (ZIP64-aware).
    pub compressed_size: u64,
    /// Uncompressed payload size in bytes (ZIP64-aware).
    pub uncompressed_size: u64,
    /// Byte offset of the corresponding Local File Header (ZIP64-aware).
    pub local_header_offset: u64,
    /// `true` when the entry name contains path traversal (`..`), absolute prefix, backslashes, or drive letters.
    pub has_suspicious_path: bool,
}

/// Summary of an inspected `.zip` archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZipArchiveSummary {
    /// Total number of Central Directory entries parsed.
    pub total_entries: usize,
    /// `true` if ZIP64 EOCD structures were present.
    pub is_zip64: bool,
    /// Archive-level EOCD comment (UTF-8 lossy if non-UTF-8).
    pub comment: String,
    /// `true` if any entry uses ForzaTech LZX method `21`.
    pub has_forza_lzx: bool,
    /// `true` if any entry uses method `22` (encrypted; TransformIT Deflate in FH5).
    pub has_forza_lzx_encrypted: bool,
    /// Count of entries flagged as encrypted (flag bit `0x0001` or method `22`).
    pub encrypted_entry_count: usize,
    /// Count of entries flagged with [`ZipEntryInfo::has_suspicious_path`].
    pub suspicious_path_count: usize,
    /// Ordered list of Central Directory entries.
    pub entries: Vec<ZipEntryInfo>,
    /// Total inspected input length in bytes.
    pub total_bytes: usize,
}

/// Single entry inside a ForzaTech `.minizip` (`PGZP`) streaming archive. The archive holds no
/// file names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MiniZipEntryInfo {
    /// Byte offset of the data in the archive.
    pub offset: u64,
    /// Bytes that the data takes in the archive, without padding.
    pub compressed_size: u64,
    /// Uncompressed size in bytes.
    pub uncompressed_size: u32,
    /// Decoded compression method (12-bit for v101+, 14-bit for v100).
    pub compression_method: ZipCompressionMethod,
    /// Zero bytes after the data, so that the next entry starts at a multiple of four.
    pub padding: u16,
    /// Index of the folder that the entry is in.
    pub folder: u32,
}

/// Summary of an inspected ForzaTech `.minizip` (`PGZP`) container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MiniZipSummary {
    /// Container version (typically `100` or `101`).
    pub version: u32,
    /// Byte offset of the folder table: how many entries lie before each folder.
    pub folder_indices_offset: u32,
    /// Number of directory file entries declared in the header.
    pub num_dir_entries: u32,
    /// Number of folders declared in the header.
    pub num_folders: u32,
    /// Number of entries in a block of the entry table.
    pub files_per_chunk: u32,
    /// Number of blocks in the entry table.
    pub num_sub_chunks: u32,
    /// Raw header flags.
    pub flags: u32,
    /// Parsed file entries from the directory table.
    pub entries: Vec<MiniZipEntryInfo>,
    /// Total inspected input length in bytes.
    pub total_bytes: usize,
}

/// Searches backwards from the tail of `bytes` for a valid ZIP EOCD signature (`PK\x05\x06`).
pub(crate) fn find_eocd_offset(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 22 {
        return None;
    }
    let min_pos = bytes.len().saturating_sub(22 + usize::from(u16::MAX));
    let max_pos = bytes.len() - 22;
    for pos in (min_pos..=max_pos).rev() {
        if bytes[pos..pos + 4] == ZIP_EOCD_SIG {
            let comment_len = usize::from(u16::from_le_bytes([bytes[pos + 20], bytes[pos + 21]]));
            if pos + 22 + comment_len == bytes.len() {
                return Some(pos);
            }
        }
    }
    None
}

/// Maximum candidate EOCD offsets inspected while backtracking past bogus comment signatures.
pub const MAX_EOCD_CANDIDATES: usize = 16;

/// Parses a ZIP archive (standard or ZIP64) strictly from its EOCD and Central Directory.
///
/// Backtracks across up to [`MAX_EOCD_CANDIDATES`] candidate EOCD signatures if a trailing
/// archive comment contains a bogus `PK\x05\x06` sequence whose Central Directory fails validation.
pub fn parse_zip_archive(bytes: &[u8]) -> Result<ZipArchiveSummary, FormatError> {
    if bytes.len() < 22 {
        return Err(FormatError::Truncated {
            context: "zip.eocd",
            offset: 0,
            needed: 22,
            available: bytes.len(),
        });
    }

    let min_pos = bytes.len().saturating_sub(22 + usize::from(u16::MAX));
    let max_pos = bytes.len() - 22;
    let max_scanned_cd_entries = (bytes.len() / 46)
        .saturating_mul(2)
        .clamp(4_096, MAX_ZIP_ENTRIES.saturating_mul(2));
    let max_scanned_cd_bytes = bytes
        .len()
        .saturating_mul(2)
        .clamp(64 * 1024, 64 * 1024 * 1024);
    let mut scanned_cd_entries = 0usize;
    let mut scanned_cd_bytes = 0usize;
    let mut seen_cd_descriptors: HashSet<(u64, u64, u64)> = HashSet::new();
    let mut first_err: Option<FormatError> = None;
    let mut tried = 0usize;

    for pos in (min_pos..=max_pos).rev() {
        if bytes[pos..pos + 4] == ZIP_EOCD_SIG {
            let comment_len = usize::from(u16::from_le_bytes([bytes[pos + 20], bytes[pos + 21]]));
            if pos + 22 + comment_len == bytes.len() {
                match parse_zip_at_eocd(
                    bytes,
                    pos,
                    &mut scanned_cd_entries,
                    max_scanned_cd_entries,
                    &mut scanned_cd_bytes,
                    max_scanned_cd_bytes,
                    &mut seen_cd_descriptors,
                ) {
                    Ok(summary) => return Ok(summary),
                    Err(
                        err @ FormatError::BoundsOverflow {
                            context: "zip.scanned_cd_entries" | "zip.scanned_cd_bytes",
                            ..
                        },
                    ) => return Err(err),
                    Err(err) => {
                        if first_err.is_none() {
                            first_err = Some(err);
                        }
                        tried += 1;
                        if tried >= MAX_EOCD_CANDIDATES {
                            break;
                        }
                    }
                }
            }
        }
    }

    Err(first_err.unwrap_or_else(|| FormatError::CorruptArchive {
        context: "zip.eocd",
        detail: "End-of-Central-Directory (PK\\x05\\x06) record not found".to_string(),
    }))
}

fn parse_zip_at_eocd(
    bytes: &[u8],
    eocd_pos: usize,
    scanned_cd_entries: &mut usize,
    max_scanned_cd_entries: usize,
    scanned_cd_bytes: &mut usize,
    max_scanned_cd_bytes: usize,
    seen_cd_descriptors: &mut HashSet<(u64, u64, u64)>,
) -> Result<ZipArchiveSummary, FormatError> {
    let mut eocd = ByteReader::new(bytes);
    eocd.set_position(eocd_pos, "zip.eocd")?;
    let _sig = eocd.read_array::<4>("zip.eocd.sig")?;
    let _disk_no = eocd.read_u16_le("zip.eocd.disk_no")?;
    let _cd_start_disk = eocd.read_u16_le("zip.eocd.cd_start_disk")?;
    let _entries_on_disk = eocd.read_u16_le("zip.eocd.entries_on_disk")?;
    let mut total_entries_u64 = u64::from(eocd.read_u16_le("zip.eocd.total_entries")?);
    let mut cd_size_u64 = u64::from(eocd.read_u32_le("zip.eocd.cd_size")?);
    let mut cd_offset_u64 = u64::from(eocd.read_u32_le("zip.eocd.cd_offset")?);
    let comment_len = usize::from(eocd.read_u16_le("zip.eocd.comment_len")?);
    let comment_bytes = eocd.read_bytes(comment_len, "zip.eocd.comment")?;

    let mut is_zip64 = false;
    let mut cd_upper_bound = eocd_pos;

    // Check for optional ZIP64 EOCD Locator immediately preceding EOCD.
    if eocd_pos >= 20 {
        let loc_pos = eocd_pos - 20;
        if bytes[loc_pos..loc_pos + 4] == ZIP64_EOCD_LOCATOR_SIG {
            is_zip64 = true;
            let mut loc = ByteReader::new(bytes);
            loc.set_position(loc_pos, "zip.zip64_locator")?;
            loc.skip(4, "zip.zip64_locator.sig")?;
            let _z64_disk = loc.read_u32_le("zip.zip64_locator.disk")?;
            let z64_eocd_offset_u64 = loc.read_u64_le("zip.zip64_locator.offset")?;
            let _total_disks = loc.read_u32_le("zip.zip64_locator.total_disks")?;

            let z64_pos =
                usize::try_from(z64_eocd_offset_u64).map_err(|_| FormatError::BoundsOverflow {
                    context: "zip.zip64_eocd.offset",
                    detail: format!("ZIP64 EOCD offset {z64_eocd_offset_u64} exceeds usize"),
                })?;
            if !z64_pos.checked_add(56).is_some_and(|end| end <= loc_pos) {
                return Err(FormatError::CorruptArchive {
                    context: "zip.zip64_eocd",
                    detail: format!(
                        "ZIP64 EOCD record at {z64_pos} (minimum 56 bytes) overlaps ZIP64 locator at {loc_pos}"
                    ),
                });
            }
            let mut z64 = ByteReader::new(bytes);
            z64.set_position(z64_pos, "zip.zip64_eocd")?;
            let z64_sig = z64.read_array::<4>("zip.zip64_eocd.sig")?;
            if z64_sig != ZIP64_EOCD_RECORD_SIG {
                return Err(FormatError::CorruptArchive {
                    context: "zip.zip64_eocd",
                    detail: format!("invalid ZIP64 EOCD signature {z64_sig:02x?}"),
                });
            }
            let record_size = z64.read_u64_le("zip.zip64_eocd.size")?;
            if record_size < 44 {
                return Err(FormatError::CorruptArchive {
                    context: "zip.zip64_eocd.size",
                    detail: format!("ZIP64 EOCD record size {record_size} is less than 44"),
                });
            }
            let record_size_usize =
                usize::try_from(record_size).map_err(|_| FormatError::BoundsOverflow {
                    context: "zip.zip64_eocd.size",
                    detail: format!("ZIP64 EOCD record size {record_size} exceeds usize"),
                })?;
            let record_end = z64_pos
                .checked_add(12)
                .and_then(|v| v.checked_add(record_size_usize));
            if !record_end.is_some_and(|end| end <= loc_pos) {
                return Err(FormatError::CorruptArchive {
                    context: "zip.zip64_eocd.size",
                    detail: format!(
                        "ZIP64 EOCD record (12 + {record_size} bytes at {z64_pos}) overlaps ZIP64 locator at {loc_pos}"
                    ),
                });
            }
            let _ver_made = z64.read_u16_le("zip.zip64_eocd.ver_made")?;
            let _ver_need = z64.read_u16_le("zip.zip64_eocd.ver_need")?;
            let _disk = z64.read_u32_le("zip.zip64_eocd.disk")?;
            let _cd_disk = z64.read_u32_le("zip.zip64_eocd.cd_disk")?;
            let _disk_entries = z64.read_u64_le("zip.zip64_eocd.disk_entries")?;
            let z64_total_entries = z64.read_u64_le("zip.zip64_eocd.total_entries")?;
            let z64_cd_size = z64.read_u64_le("zip.zip64_eocd.cd_size")?;
            let z64_cd_offset = z64.read_u64_le("zip.zip64_eocd.cd_offset")?;

            if total_entries_u64 == u64::from(u16::MAX) {
                total_entries_u64 = z64_total_entries;
            }
            if cd_size_u64 == u64::from(u32::MAX) {
                cd_size_u64 = z64_cd_size;
            }
            if cd_offset_u64 == u64::from(u32::MAX) {
                cd_offset_u64 = z64_cd_offset;
            }
            cd_upper_bound = z64_pos;
        }
    }

    let total_entries =
        usize::try_from(total_entries_u64).map_err(|_| FormatError::BoundsOverflow {
            context: "zip.total_entries",
            detail: format!("entry count {total_entries_u64} exceeds usize"),
        })?;
    let cd_size = usize::try_from(cd_size_u64).map_err(|_| FormatError::BoundsOverflow {
        context: "zip.cd_size",
        detail: format!("Central Directory size {cd_size_u64} exceeds usize"),
    })?;
    let cd_offset = usize::try_from(cd_offset_u64).map_err(|_| FormatError::BoundsOverflow {
        context: "zip.cd_offset",
        detail: format!("Central Directory offset {cd_offset_u64} exceeds usize"),
    })?;

    let cd_end = cd_offset
        .checked_add(cd_size)
        .ok_or_else(|| FormatError::BoundsOverflow {
            context: "zip.cd_bounds",
            detail: format!("cd_offset {cd_offset} + cd_size {cd_size} overflowed"),
        })?;
    if cd_end > cd_upper_bound {
        return Err(FormatError::CorruptArchive {
            context: "zip.cd_bounds",
            detail: format!(
                "Central Directory range {cd_offset}..{cd_end} overlaps EOCD at {cd_upper_bound}"
            ),
        });
    }

    if !seen_cd_descriptors.insert((cd_offset_u64, cd_size_u64, total_entries_u64)) {
        return Err(FormatError::CorruptArchive {
            context: "zip.cd_duplicate_descriptor",
            detail: format!(
                "duplicate failing Central Directory descriptor (offset={cd_offset_u64}, size={cd_size_u64}, entries={total_entries_u64})"
            ),
        });
    }

    let cd_slice = &bytes[cd_offset..cd_end];
    let cap = checked_capacity(total_entries, 46, cd_slice.len(), MAX_ZIP_ENTRIES, "zip.cd")?;
    if total_entries > 0 && !cd_slice.starts_with(&ZIP_CD_HEADER_SIG) {
        let found = cd_slice.get(..4).unwrap_or(cd_slice);
        return Err(FormatError::CorruptArchive {
            context: "zip.cd.entry.sig",
            detail: format!(
                "expected Central Directory signature PK\\x01\\x02, found {found:02x?}"
            ),
        });
    }

    let mut cd = ByteReader::new(cd_slice);
    // Cap upfront pre-allocation at 64 entries (<= 4.6 KiB) to avoid eager allocation churn
    // across up to `MAX_EOCD_CANDIDATES` bogus EOCDs while scaling smoothly for valid archives.
    let mut entries = Vec::with_capacity(cap.min(64));
    let mut has_forza_lzx = false;
    let mut has_forza_lzx_encrypted = false;
    let mut encrypted_entry_count = 0usize;
    let mut suspicious_path_count = 0usize;

    for _ in 0..total_entries {
        *scanned_cd_entries = scanned_cd_entries.saturating_add(1);
        if *scanned_cd_entries > max_scanned_cd_entries {
            return Err(FormatError::BoundsOverflow {
                context: "zip.scanned_cd_entries",
                detail: format!(
                    "cumulative Central Directory entries scanned ({}) exceeds safety cap {max_scanned_cd_entries}",
                    *scanned_cd_entries
                ),
            });
        }
        let sig = cd.read_array::<4>("zip.cd.entry.sig")?;
        if sig != ZIP_CD_HEADER_SIG {
            return Err(FormatError::CorruptArchive {
                context: "zip.cd.entry.sig",
                detail: format!(
                    "expected Central Directory signature PK\\x01\\x02, found {sig:02x?}"
                ),
            });
        }
        let _ver_made = cd.read_u16_le("zip.cd.entry.ver_made")?;
        let _ver_need = cd.read_u16_le("zip.cd.entry.ver_need")?;
        let gp_flags = cd.read_u16_le("zip.cd.entry.gp_flags")?;
        let method_raw = cd.read_u16_le("zip.cd.entry.method")?;
        let _mod_time = cd.read_u16_le("zip.cd.entry.mod_time")?;
        let _mod_date = cd.read_u16_le("zip.cd.entry.mod_date")?;
        let crc32 = cd.read_u32_le("zip.cd.entry.crc32")?;
        let mut compressed_size = u64::from(cd.read_u32_le("zip.cd.entry.compressed_size")?);
        let mut uncompressed_size = u64::from(cd.read_u32_le("zip.cd.entry.uncompressed_size")?);
        let name_len = usize::from(cd.read_u16_le("zip.cd.entry.name_len")?);
        let extra_len = usize::from(cd.read_u16_le("zip.cd.entry.extra_len")?);
        let entry_comment_len = usize::from(cd.read_u16_le("zip.cd.entry.comment_len")?);
        let _disk_start = cd.read_u16_le("zip.cd.entry.disk_start")?;
        let _int_attrs = cd.read_u16_le("zip.cd.entry.int_attrs")?;
        let _ext_attrs = cd.read_u32_le("zip.cd.entry.ext_attrs")?;
        let mut local_header_offset =
            u64::from(cd.read_u32_le("zip.cd.entry.local_header_offset")?);

        let entry_wire_bytes = 46usize
            .saturating_add(name_len)
            .saturating_add(extra_len)
            .saturating_add(entry_comment_len);
        *scanned_cd_bytes = scanned_cd_bytes
            .checked_add(entry_wire_bytes)
            .ok_or_else(|| FormatError::BoundsOverflow {
                context: "zip.scanned_cd_bytes",
                detail: "cumulative Central Directory bytes scanned overflowed usize".to_string(),
            })?;
        if *scanned_cd_bytes > max_scanned_cd_bytes {
            return Err(FormatError::BoundsOverflow {
                context: "zip.scanned_cd_bytes",
                detail: format!(
                    "cumulative Central Directory bytes scanned ({}) exceeds safety cap {max_scanned_cd_bytes}",
                    *scanned_cd_bytes
                ),
            });
        }

        let name_offset = cd_offset + cd.position();
        let name_raw = cd.read_bytes(name_len, "zip.cd.entry.name")?;
        let name = if (gp_flags & 0x0800) != 0 {
            std::str::from_utf8(name_raw)
                .map_err(|err| FormatError::InvalidUtf8 {
                    context: "zip.cd.entry.name",
                    offset: name_offset,
                    detail: err.to_string(),
                })?
                .to_owned()
        } else {
            String::from_utf8_lossy(name_raw).into_owned()
        };

        let extra_raw = cd.read_bytes(extra_len, "zip.cd.entry.extra")?;
        let _comment_raw = cd.read_bytes(entry_comment_len, "zip.cd.entry.comment")?;

        // Upgrade ZIP64 0xFFFF_FFFF sentinels from extra field header ID 0x0001 if present.
        if compressed_size == u64::from(u32::MAX)
            || uncompressed_size == u64::from(u32::MAX)
            || local_header_offset == u64::from(u32::MAX)
        {
            is_zip64 = true;
            apply_zip64_extra(
                extra_raw,
                &mut uncompressed_size,
                &mut compressed_size,
                &mut local_header_offset,
            )?;
        }

        let compression_method = ZipCompressionMethod::from_u16(method_raw);
        let is_flag_encrypted = (gp_flags & 0x0001) != 0;
        let is_encrypted =
            is_flag_encrypted || compression_method == ZipCompressionMethod::ForzaLzxEncrypted;

        if compression_method == ZipCompressionMethod::ForzaLzx {
            has_forza_lzx = true;
        }
        if compression_method == ZipCompressionMethod::ForzaLzxEncrypted {
            has_forza_lzx_encrypted = true;
        }
        if is_encrypted {
            encrypted_entry_count += 1;
        }

        let has_suspicious_path = is_suspicious_zip_path(&name);
        if has_suspicious_path {
            suspicious_path_count += 1;
        }

        entries.push(ZipEntryInfo {
            name,
            compression_method,
            general_purpose_flags: gp_flags,
            is_flag_encrypted,
            is_encrypted,
            crc32,
            compressed_size,
            uncompressed_size,
            local_header_offset,
            has_suspicious_path,
        });
    }

    let comment = String::from_utf8_lossy(comment_bytes).into_owned();
    Ok(ZipArchiveSummary {
        total_entries: entries.len(),
        is_zip64,
        comment,
        has_forza_lzx,
        has_forza_lzx_encrypted,
        encrypted_entry_count,
        suspicious_path_count,
        entries,
        total_bytes: bytes.len(),
    })
}

fn apply_zip64_extra(
    extra: &[u8],
    uncompressed_size: &mut u64,
    compressed_size: &mut u64,
    local_header_offset: &mut u64,
) -> Result<(), FormatError> {
    let mut reader = ByteReader::new(extra);
    while reader.remaining() >= 4 {
        let header_id = reader.read_u16_le("zip.extra.header_id")?;
        let data_size = usize::from(reader.read_u16_le("zip.extra.data_size")?);
        let field_data = reader.read_bytes(data_size, "zip.extra.data")?;
        if header_id == 0x0001 {
            let mut z = ByteReader::new(field_data);
            if *uncompressed_size == u64::from(u32::MAX) {
                *uncompressed_size = z.read_u64_le("zip.extra.zip64.uncompressed_size")?;
            }
            if *compressed_size == u64::from(u32::MAX) {
                *compressed_size = z.read_u64_le("zip.extra.zip64.compressed_size")?;
            }
            if *local_header_offset == u64::from(u32::MAX) {
                *local_header_offset = z.read_u64_le("zip.extra.zip64.local_header_offset")?;
            }
            return Ok(());
        }
    }
    Ok(())
}

fn is_suspicious_zip_path(path: &str) -> bool {
    if path.is_empty()
        || path.starts_with('/')
        || path.starts_with('\\')
        || path.contains('\\')
        || path.contains('\0')
    {
        return true;
    }
    // Check Windows drive prefix like `C:`
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return true;
    }
    path.split('/').any(|seg| seg == "..")
}

/// How much of a `.minizip` is read for its tables. The largest known one, with about 200,000
/// entries, needs a few MiB.
const MINIZIP_HEAD_BYTES: u64 = 64 * 1024 * 1024;

/// Reads the tables of a `.minizip` file. An archive can be larger than the memory, so only its
/// first part is read.
pub fn inspect_minizip_file(path: &Path) -> Result<MiniZipSummary, FormatError> {
    let file = File::open(path)?;
    let total = file.metadata()?.len();
    let mut head = Vec::new();
    file.take(MINIZIP_HEAD_BYTES).read_to_end(&mut head)?;
    let mut summary = parse_minizip(&head)?;
    summary.total_bytes = usize::try_from(total).unwrap_or(usize::MAX);
    Ok(summary)
}

/// Parses the header and the tables of a ForzaTech `.minizip` (`PGZP`) streaming archive.
///
/// The tables stand at the start, so `bytes` can be the first part of a large archive. After the
/// header come the folder table and then the entries in blocks, each led by the 64-bit offset
/// that its entries count from.
pub fn parse_minizip(bytes: &[u8]) -> Result<MiniZipSummary, FormatError> {
    let corrupt = |detail: String| FormatError::CorruptArchive {
        context: "minizip.tables",
        detail,
    };
    let mut reader = ByteReader::new(bytes);
    let magic = reader.read_array::<4>("minizip.magic")?;
    if magic != MINIZIP_MAGIC {
        return Err(FormatError::InvalidMagic {
            format: "minizip",
            expected: "b\"PGZP\"",
            found: magic.to_vec(),
        });
    }
    let version = reader.read_u32_le("minizip.version")?;
    if version < 100 {
        return Err(FormatError::UnsupportedVersion {
            format: "minizip",
            version: version.to_string(),
        });
    }
    let folder_indices_offset = reader.read_u32_le("minizip.folder_indices_offset")?;
    let num_dir_entries = reader.read_u32_le("minizip.num_dir_entries")?;
    let num_folders = reader.read_u32_le("minizip.num_folders")?;
    let files_per_chunk = reader.read_u32_le("minizip.files_per_chunk")?;
    let num_sub_chunks = reader.read_u32_le("minizip.num_sub_chunks")?;
    let flags = reader.read_u32_le("minizip.flags")?;

    if num_dir_entries > 0 && files_per_chunk == 0 {
        return Err(FormatError::BoundsOverflow {
            context: "minizip.files_per_chunk",
            detail: "files_per_chunk cannot be zero when num_dir_entries > 0".to_string(),
        });
    }
    if (num_sub_chunks as usize) > MAX_MINIZIP_ENTRIES {
        return Err(FormatError::BoundsOverflow {
            context: "minizip.num_sub_chunks",
            detail: format!(
                "num_sub_chunks {num_sub_chunks} exceeds safety cap {MAX_MINIZIP_ENTRIES}"
            ),
        });
    }

    let entry_count = num_dir_entries as usize;
    if entry_count.div_ceil(files_per_chunk.max(1) as usize) != num_sub_chunks as usize {
        return Err(corrupt(format!(
            "{num_dir_entries} entries in blocks of {files_per_chunk} do not make {num_sub_chunks} blocks"
        )));
    }

    // How many entries lie before each folder, and at the end how many there are.
    reader.set_position(folder_indices_offset as usize, "minizip.folders")?;
    let folder_count = (num_folders as usize).saturating_add(1);
    let _ = checked_capacity(
        folder_count,
        4,
        reader.remaining(),
        MAX_MINIZIP_ENTRIES,
        "minizip.folders",
    )?;
    let mut before = Vec::with_capacity(folder_count);
    for _ in 0..folder_count {
        before.push(reader.read_u32_le("minizip.folders")?);
    }
    if before[0] != 0 || before[folder_count - 1] != num_dir_entries || !before.is_sorted() {
        return Err(corrupt(
            "the folder table does not count up to the number of entries".to_owned(),
        ));
    }
    let start = reader.position().next_multiple_of(8);
    reader.set_position(start, "minizip.entries")?;

    let entry_cap = checked_capacity(
        entry_count,
        12,
        reader.remaining(),
        MAX_MINIZIP_ENTRIES,
        "minizip.entries",
    )?;
    let mut entries: Vec<MiniZipEntryInfo> = Vec::with_capacity(entry_cap);
    let mut folder = 0usize;
    let mut base = 0u64;
    // One more round than there are entries: the last record only says where the data ends.
    for index in 0..=entry_count {
        let last = index == entry_count;
        if !last && index % files_per_chunk as usize == 0 {
            base = reader.read_u64_le("minizip.block.base")?;
        }
        if last && index == 0 {
            break;
        }
        let rel_offset = reader.read_u32_le("minizip.entry.rel_offset")?;
        let uncompressed_size = reader.read_u32_le("minizip.entry.uncompressed_size")?;
        let entry_flags = reader.read_u16_le("minizip.entry.flags")?;
        let stored_folder = reader.read_u16_le("minizip.entry.folder")?;
        let offset = base
            .checked_add(u64::from(rel_offset))
            .ok_or_else(|| corrupt(format!("the offset of entry {index} is too large")))?;
        if let Some(previous) = entries.last_mut() {
            previous.compressed_size = offset
                .checked_sub(previous.offset)
                .and_then(|n| n.checked_sub(u64::from(previous.padding)))
                .ok_or_else(|| {
                    corrupt(format!(
                        "entry {index} starts before the one before it ends"
                    ))
                })?;
        }
        if last {
            break;
        }
        while before[folder + 1] as usize <= index {
            folder += 1;
        }
        // The archive keeps the low 16 bits only, and there can be more folders.
        if folder & 0xFFFF != usize::from(stored_folder) {
            return Err(corrupt(format!(
                "entry {index} says folder {stored_folder}, the folder table says {folder}"
            )));
        }
        let (method_raw, padding) = if version >= 101 {
            (entry_flags & 0x0FFF, entry_flags >> 12)
        } else {
            (entry_flags & 0x3FFF, entry_flags >> 14)
        };
        entries.push(MiniZipEntryInfo {
            offset,
            compressed_size: 0,
            uncompressed_size,
            compression_method: ZipCompressionMethod::from_u16(method_raw),
            padding,
            folder: folder as u32,
        });
    }

    Ok(MiniZipSummary {
        version,
        folder_indices_offset,
        num_dir_entries,
        num_folders,
        files_per_chunk,
        num_sub_chunks,
        flags,
        entries,
        total_bytes: bytes.len(),
    })
}

/// Normalizes a ZIP archive entry path for lookup (`\` -> `/`, stripping leading `./` and `/`).
pub fn normalize_zip_entry_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    let mut cur = replaced.as_str();
    loop {
        if let Some(rest) = cur.strip_prefix("./") {
            cur = rest;
        } else if let Some(rest) = cur.strip_prefix('/') {
            cur = rest;
        } else {
            break;
        }
    }
    cur.to_owned()
}

/// Extracts a single Store (`0`) or Deflate (`8`) entry from an in-memory `.zip` buffer.
///
/// Normalizes lookup paths (`\` -> `/`, stripping leading `./` and `/`), strictly caps
/// uncompressed output at `max_uncompressed_bytes` during streaming inflation, verifies
/// CRC-32 and declared size bounds, decodes Forza LZX (`21`), and rejects method `22` or bit-0 encrypted
/// entries with [`FormatError::EncryptedNoKeys`].
pub fn extract_zip_entry(
    bytes: &[u8],
    entry_name: &str,
    max_uncompressed_bytes: usize,
) -> Result<Vec<u8>, FormatError> {
    let target_norm = normalize_zip_entry_path(entry_name);
    if target_norm.is_empty() {
        return Err(FormatError::CorruptArchive {
            context: "zip.extract.entry_name",
            detail: "archive entry lookup path must not be empty".to_owned(),
        });
    }

    // Validate archive EOCD / ZIP64 / Central Directory bounds with hardened caps first.
    let summary = parse_zip_archive(bytes)?;
    if let Some(entry) = find_summary_entry(&summary.entries, entry_name, &target_norm) {
        validate_extractable_entry_meta(
            &entry.name,
            entry.compression_method,
            entry.is_flag_encrypted,
            entry.uncompressed_size,
            max_uncompressed_bytes,
        )?;
    }

    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(map_zip_err)?;
    extract_from_zip_archive(
        &mut archive,
        entry_name,
        &target_norm,
        max_uncompressed_bytes,
    )
}

/// Extracts a single Store (`0`) or Deflate (`8`) entry directly from an on-disk `.zip` file.
///
/// Streams only the target member without reading the entire archive into memory, enforcing
/// `max_uncompressed_bytes`, CRC-32 checks, Forza LZX (`21`) decoding and encrypted entry rejection.
pub fn extract_zip_entry_from_file(
    path: &Path,
    entry_name: &str,
    max_uncompressed_bytes: usize,
) -> Result<Vec<u8>, FormatError> {
    let target_norm = normalize_zip_entry_path(entry_name);
    if target_norm.is_empty() {
        return Err(FormatError::CorruptArchive {
            context: "zip.extract.entry_name",
            detail: "archive entry lookup path must not be empty".to_owned(),
        });
    }

    let mut file = File::open(path)?;
    let mut magic = [0u8; 4];
    if file.read_exact(&mut magic).is_ok() && magic == MINIZIP_MAGIC {
        return Err(FormatError::UnsupportedVersion {
            format: "minizip",
            version: "PGZP streaming archives require runtime extraction and do not support ZIP entry extraction".to_owned(),
        });
    }
    drop(file);

    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let mut archive = zip::ZipArchive::new(reader).map_err(map_zip_err)?;
    extract_from_zip_archive(
        &mut archive,
        entry_name,
        &target_norm,
        max_uncompressed_bytes,
    )
}

/// One file in a `.zip` archive, as listed in its Central Directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipMember {
    /// Path inside the archive, as stored.
    pub name: String,
    /// CRC-32 of the uncompressed bytes.
    pub crc32: u32,
    /// Declared uncompressed size in bytes.
    pub uncompressed_size: u64,
}

/// Lists the files of an on-disk `.zip` without reading their contents. Folders and entries
/// whose name is not valid text are left out.
pub fn list_zip_members(path: &Path) -> Result<Vec<ZipMember>, FormatError> {
    let reader = BufReader::new(File::open(path)?);
    let archive = zip::ZipArchive::new(reader).map_err(map_zip_err)?;
    let mut members = Vec::with_capacity(archive.len().min(4096));
    for i in 0..archive.len() {
        let entry = archive.by_index_data(i).map_err(map_zip_err)?;
        let Ok(name) = entry.name() else { continue };
        if entry.is_dir() {
            continue;
        }
        members.push(ZipMember {
            name: name.into_owned(),
            crc32: entry.crc32(),
            uncompressed_size: entry.size(),
        });
    }
    Ok(members)
}

fn find_summary_entry<'a>(
    entries: &'a [ZipEntryInfo],
    raw_lookup: &str,
    target_norm: &str,
) -> Option<&'a ZipEntryInfo> {
    entries.iter().find(|e| e.name == raw_lookup).or_else(|| {
        entries
            .iter()
            .find(|e| normalize_zip_entry_path(&e.name) == target_norm)
    })
}

fn validate_extractable_entry_meta(
    entry_display_name: &str,
    method: ZipCompressionMethod,
    is_flag_encrypted: bool,
    declared_uncompressed: u64,
    max_uncompressed_bytes: usize,
) -> Result<(), FormatError> {
    match method {
        ZipCompressionMethod::ForzaLzxEncrypted => {
            return Err(FormatError::EncryptedNoKeys {
                format: "zip",
                detail: format!(
                    "entry '{entry_display_name}' is encrypted (method 22, TransformIT) and is only readable at runtime after the game decrypts it"
                ),
            });
        }
        ZipCompressionMethod::Lz4 | ZipCompressionMethod::Other(_) => {
            let other = method.to_u16();
            if is_flag_encrypted {
                return Err(FormatError::EncryptedNoKeys {
                    format: "zip",
                    detail: format!(
                        "entry '{entry_display_name}' uses encrypted storage (method {other}, general-purpose bit 0 set) and requires runtime post-decryption extraction"
                    ),
                });
            }
            return Err(FormatError::UnsupportedVersion {
                format: "zip",
                version: format!(
                    "compression method {other} for entry '{entry_display_name}' (only Store=0, Deflate=8 and Forza LZX=21 are supported)"
                ),
            });
        }
        ZipCompressionMethod::Store
        | ZipCompressionMethod::Deflate
        | ZipCompressionMethod::ForzaLzx => {
            if is_flag_encrypted {
                return Err(FormatError::EncryptedNoKeys {
                    format: "zip",
                    detail: format!(
                        "entry '{entry_display_name}' uses encrypted storage (general-purpose bit 0 set) and requires runtime post-decryption extraction"
                    ),
                });
            }
        }
    }

    let max_u64 = u64::try_from(max_uncompressed_bytes).unwrap_or(u64::MAX);
    if declared_uncompressed > max_u64 {
        return Err(FormatError::BoundsOverflow {
            context: "zip.extract.max_uncompressed_bytes",
            detail: format!(
                "ZIP entry '{entry_display_name}' declared uncompressed size {declared_uncompressed} bytes exceeds safety cap {max_uncompressed_bytes} bytes"
            ),
        });
    }
    Ok(())
}

fn extract_from_zip_archive<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    raw_lookup: &str,
    target_norm: &str,
    max_uncompressed_bytes: usize,
) -> Result<Vec<u8>, FormatError> {
    let mut exact_idx = None;
    let mut norm_idx = None;
    for i in 0..archive.len() {
        let entry = archive.by_index_data(i).map_err(map_zip_err)?;
        let name = entry.name().map_err(map_zip_err)?;
        if name == raw_lookup {
            exact_idx = Some(i);
            break;
        }
        if norm_idx.is_none() && normalize_zip_entry_path(&name) == target_norm {
            norm_idx = Some(i);
        }
    }

    let idx = exact_idx
        .or(norm_idx)
        .ok_or_else(|| FormatError::EntryNotFound {
            container: "zip",
            entry: target_norm.to_owned(),
        })?;

    let (entry_display_name, method, is_flag_encrypted, declared_uncompressed, is_dir) = {
        let meta = archive.by_index_data(idx).map_err(map_zip_err)?;
        let name = meta.name().map_err(map_zip_err)?.into_owned();
        #[allow(deprecated)]
        let method_raw = meta.compression().to_u16();
        let method = ZipCompressionMethod::from_u16(method_raw);
        let encrypted = meta.encrypted();
        let size = meta.size();
        let is_dir = meta.is_dir();
        (name, method, encrypted, size, is_dir)
    };

    if is_dir {
        return Err(FormatError::CorruptArchive {
            context: "zip.extract",
            detail: format!("ZIP entry '{entry_display_name}' is a directory, not a file"),
        });
    }

    validate_extractable_entry_meta(
        &entry_display_name,
        method,
        is_flag_encrypted,
        declared_uncompressed,
        max_uncompressed_bytes,
    )?;

    if method == ZipCompressionMethod::ForzaLzx {
        return extract_lzx_entry(
            archive,
            idx,
            &entry_display_name,
            declared_uncompressed,
            max_uncompressed_bytes,
        );
    }

    let mut entry_reader = archive.by_index(idx).map_err(map_zip_err)?;
    let initial_cap = usize::try_from(declared_uncompressed)
        .unwrap_or(max_uncompressed_bytes)
        .min(max_uncompressed_bytes)
        .min(64 * 1024);
    let mut out = Vec::with_capacity(initial_cap);
    let mut chunk = [0u8; 8192];

    loop {
        match entry_reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let next_len = out.len().checked_add(n).ok_or_else(|| {
                    FormatError::BoundsOverflow {
                        context: "zip.extract.max_uncompressed_bytes",
                        detail: format!(
                            "decompressed size overflowed usize while extracting '{entry_display_name}'"
                        ),
                    }
                })?;
                if next_len > max_uncompressed_bytes {
                    return Err(FormatError::BoundsOverflow {
                        context: "zip.extract.max_uncompressed_bytes",
                        detail: format!(
                            "ZIP entry '{entry_display_name}' decompressed output exceeded safety cap {max_uncompressed_bytes} bytes"
                        ),
                    });
                }
                out.extend_from_slice(&chunk[..n]);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => {
                return Err(map_extract_read_io_err(
                    err,
                    &entry_display_name,
                    max_uncompressed_bytes,
                ));
            }
        }
    }

    if (out.len() as u64) != declared_uncompressed {
        return Err(FormatError::CorruptArchive {
            context: "zip.extract.uncompressed_size",
            detail: format!(
                "ZIP entry '{entry_display_name}' decompressed to {} bytes, expected declared {declared_uncompressed} bytes",
                out.len()
            ),
        });
    }

    Ok(out)
}

/// Reads a method-21 entry's raw bytes and decodes them with [`crate::lzx`], then checks the
/// CRC-32 from the central directory.
fn extract_lzx_entry<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    idx: usize,
    entry_display_name: &str,
    declared_uncompressed: u64,
    max_uncompressed_bytes: usize,
) -> Result<Vec<u8>, FormatError> {
    let mut raw_entry = archive.by_index_raw(idx).map_err(map_zip_err)?;
    let expected_crc = raw_entry.crc32();
    let compressed_size = raw_entry.compressed_size();
    // LZX never expands input by more than a few bytes per 32 KiB frame, so a compressed
    // size far beyond the output cap is malformed.
    let compressed_cap = u64::try_from(max_uncompressed_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(64 * 1024);
    if compressed_size > compressed_cap {
        return Err(FormatError::BoundsOverflow {
            context: "zip.extract.lzx.compressed_size",
            detail: format!(
                "ZIP entry '{entry_display_name}' compressed size {compressed_size} exceeds cap {compressed_cap}"
            ),
        });
    }
    let mut compressed =
        Vec::with_capacity(usize::try_from(compressed_size).unwrap_or(0).min(1 << 20));
    (&mut raw_entry)
        .take(compressed_size)
        .read_to_end(&mut compressed)
        .map_err(|e| map_extract_read_io_err(e, entry_display_name, max_uncompressed_bytes))?;
    drop(raw_entry);

    let expected_len =
        usize::try_from(declared_uncompressed).map_err(|_| FormatError::BoundsOverflow {
            context: "zip.extract.max_uncompressed_bytes",
            detail: format!("ZIP entry '{entry_display_name}' declared size overflows usize"),
        })?;
    let out = crate::lzx::decompress_xmem_lzx(
        &compressed,
        expected_len,
        crate::lzx::DEFAULT_LZX_WINDOW,
        max_uncompressed_bytes,
    )?;

    let actual_crc = crc32fast::hash(&out);
    if actual_crc != expected_crc {
        return Err(FormatError::CorruptArchive {
            context: "zip.extract.crc32",
            detail: format!(
                "CRC-32 mismatch extracting '{entry_display_name}': expected {expected_crc:08x}, got {actual_crc:08x}"
            ),
        });
    }
    Ok(out)
}

fn map_zip_err(err: ZipError) -> FormatError {
    match err {
        ZipError::FileNotFound => FormatError::EntryNotFound {
            container: "zip",
            entry: String::new(),
        },
        ZipError::InvalidPassword | ZipError::UnsupportedArchive(ZipError::PASSWORD_REQUIRED) => {
            FormatError::EncryptedNoKeys {
                format: "zip",
                detail: "ZIP entry is encrypted and requires runtime post-decryption extraction"
                    .to_owned(),
            }
        }
        ZipError::CompressionMethodNotSupported(22) => FormatError::EncryptedNoKeys {
            format: "zip",
            detail: "entry is encrypted (method 22, TransformIT) and is only readable at runtime after the game decrypts it".to_owned(),
        },
        ZipError::CompressionMethodNotSupported(id) => FormatError::UnsupportedVersion {
            format: "zip",
            version: format!("compression method {id}"),
        },
        ZipError::DecompressedSizeLimitExceeded { size, limit } => FormatError::BoundsOverflow {
            context: "zip.extract.max_uncompressed_bytes",
            detail: format!("decompressed size {size} exceeds limit {limit}"),
        },
        ZipError::DecompressedSizeUnknown => FormatError::BoundsOverflow {
            context: "zip.extract.uncompressed_size",
            detail: "decompressed size is unknown and cannot be bounded safely".to_owned(),
        },
        ZipError::UnsupportedArchive(msg) => FormatError::UnsupportedVersion {
            format: "zip",
            version: msg.to_owned(),
        },
        ZipError::InvalidArchive(msg) => FormatError::CorruptArchive {
            context: "zip.extract",
            detail: msg.into_owned(),
        },
        ZipError::Io(io_err) => map_extract_read_io_err(io_err, "", 0),
        other => FormatError::CorruptArchive {
            context: "zip.extract",
            detail: other.to_string(),
        },
    }
}

fn map_extract_read_io_err(
    err: std::io::Error,
    entry_name: &str,
    max_uncompressed_bytes: usize,
) -> FormatError {
    let msg = err.to_string();
    if err.kind() == ErrorKind::InvalidData {
        if msg.contains("larger than its declared uncompressed size") {
            return FormatError::BoundsOverflow {
                context: "zip.extract.zip_bomb",
                detail: format!(
                    "ZIP entry '{entry_name}' decompressed stream exceeded its declared uncompressed size (cap={max_uncompressed_bytes}): {msg}"
                ),
            };
        }
        if msg.contains("Invalid checksum") {
            return FormatError::CorruptArchive {
                context: "zip.extract.crc32",
                detail: format!("CRC-32 checksum mismatch extracting '{entry_name}': {msg}"),
            };
        }
        return FormatError::CorruptArchive {
            context: "zip.extract.stream",
            detail: format!("corrupt compressed stream for '{entry_name}': {msg}"),
        };
    }
    if err.kind() == ErrorKind::UnexpectedEof {
        return FormatError::Truncated {
            context: "zip.extract.stream",
            offset: 0,
            needed: 1,
            available: 0,
        };
    }
    FormatError::Io(err)
}

/// Entry specification for [`build_synthetic_zip`] test fixtures.
#[derive(Debug, Clone)]
pub struct SyntheticZipEntry<'a> {
    /// Archive entry name.
    pub name: &'a str,
    /// Compression method (e.g. `0`, `8`, `21`, `22`).
    pub method: u16,
    /// General-purpose bit flags (e.g. `0x0001` encrypted, `0x0800` UTF-8).
    pub general_purpose_flags: u16,
    /// Raw stored/compressed payload bytes.
    pub payload: &'a [u8],
    /// Declared uncompressed size in bytes.
    pub uncompressed_size: u64,
    /// Optional CRC-32 value.
    pub crc32: u32,
}

/// Builds a structurally valid ZIP archive (including ForzaTech methods 21/22 and optional ZIP64).
pub fn build_synthetic_zip(
    entries: &[SyntheticZipEntry<'_>],
    comment: &str,
    force_zip64: bool,
) -> Result<Vec<u8>, FormatError> {
    let mut out = Vec::new();
    let mut local_offsets = Vec::with_capacity(entries.len());

    // Write Local File Headers + payloads.
    for entry in entries {
        let local_offset = out.len() as u64;
        local_offsets.push(local_offset);
        let name_bytes = entry.name.as_bytes();
        let name_len =
            u16::try_from(name_bytes.len()).map_err(|_| FormatError::BoundsOverflow {
                context: "zip.builder.name_len",
                detail: "entry name exceeds u16::MAX".to_string(),
            })?;
        let comp_u32 = u32::try_from(entry.payload.len()).unwrap_or(u32::MAX);
        let uncomp_u32 = u32::try_from(entry.uncompressed_size).unwrap_or(u32::MAX);

        out.extend_from_slice(&ZIP_LOCAL_HEADER_SIG);
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&entry.general_purpose_flags.to_le_bytes());
        out.extend_from_slice(&entry.method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&entry.crc32.to_le_bytes());
        out.extend_from_slice(&comp_u32.to_le_bytes());
        out.extend_from_slice(&uncomp_u32.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(entry.payload);
    }

    let cd_offset = out.len() as u64;
    for (entry, &local_offset) in entries.iter().zip(local_offsets.iter()) {
        let name_bytes = entry.name.as_bytes();
        let name_len = name_bytes.len() as u16;
        let comp_u64 = entry.payload.len() as u64;
        let need_z64_uncomp = force_zip64 || entry.uncompressed_size >= u64::from(u32::MAX);
        let need_z64_comp = force_zip64 || comp_u64 >= u64::from(u32::MAX);
        let need_z64_off = force_zip64 || local_offset >= u64::from(u32::MAX);

        let mut extra = Vec::new();
        if need_z64_uncomp || need_z64_comp || need_z64_off {
            let mut z64_fields = Vec::new();
            if need_z64_uncomp {
                z64_fields.extend_from_slice(&entry.uncompressed_size.to_le_bytes());
            }
            if need_z64_comp {
                z64_fields.extend_from_slice(&comp_u64.to_le_bytes());
            }
            if need_z64_off {
                z64_fields.extend_from_slice(&local_offset.to_le_bytes());
            }
            extra.extend_from_slice(&0x0001u16.to_le_bytes());
            extra.extend_from_slice(&(z64_fields.len() as u16).to_le_bytes());
            extra.extend_from_slice(&z64_fields);
        }

        out.extend_from_slice(&ZIP_CD_HEADER_SIG);
        out.extend_from_slice(&45u16.to_le_bytes()); // version made by
        out.extend_from_slice(&45u16.to_le_bytes()); // version needed
        out.extend_from_slice(&entry.general_purpose_flags.to_le_bytes());
        out.extend_from_slice(&entry.method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&entry.crc32.to_le_bytes());
        out.extend_from_slice(
            &(if need_z64_comp {
                u32::MAX
            } else {
                comp_u64 as u32
            })
            .to_le_bytes(),
        );
        out.extend_from_slice(
            &(if need_z64_uncomp {
                u32::MAX
            } else {
                entry.uncompressed_size as u32
            })
            .to_le_bytes(),
        );
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&(extra.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // comment len
        out.extend_from_slice(&0u16.to_le_bytes()); // disk start
        out.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        out.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        out.extend_from_slice(
            &(if need_z64_off {
                u32::MAX
            } else {
                local_offset as u32
            })
            .to_le_bytes(),
        );
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&extra);
    }

    let cd_size = (out.len() as u64) - cd_offset;
    let use_zip64 = force_zip64
        || entries.len() >= usize::from(u16::MAX)
        || cd_size >= u64::from(u32::MAX)
        || cd_offset >= u64::from(u32::MAX);

    if use_zip64 {
        let z64_eocd_offset = out.len() as u64;
        // ZIP64 EOCD Record (56 bytes)
        out.extend_from_slice(&ZIP64_EOCD_RECORD_SIG);
        out.extend_from_slice(&44u64.to_le_bytes());
        out.extend_from_slice(&45u16.to_le_bytes());
        out.extend_from_slice(&45u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u64).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u64).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());

        // ZIP64 EOCD Locator (20 bytes)
        out.extend_from_slice(&ZIP64_EOCD_LOCATOR_SIG);
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&z64_eocd_offset.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
    }

    let comment_bytes = comment.as_bytes();
    let comment_len =
        u16::try_from(comment_bytes.len()).map_err(|_| FormatError::BoundsOverflow {
            context: "zip.builder.comment",
            detail: "ZIP comment exceeds u16::MAX".to_string(),
        })?;

    out.extend_from_slice(&ZIP_EOCD_SIG);
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    let entries_16 = if use_zip64 {
        u16::MAX
    } else {
        entries.len() as u16
    };
    out.extend_from_slice(&entries_16.to_le_bytes());
    out.extend_from_slice(&entries_16.to_le_bytes());
    out.extend_from_slice(&(if use_zip64 { u32::MAX } else { cd_size as u32 }).to_le_bytes());
    out.extend_from_slice(
        &(if use_zip64 {
            u32::MAX
        } else {
            cd_offset as u32
        })
        .to_le_bytes(),
    );
    out.extend_from_slice(&comment_len.to_le_bytes());
    out.extend_from_slice(comment_bytes);
    Ok(out)
}

/// Entry descriptor for [`build_synthetic_minizip`] test fixtures.
#[derive(Debug, Clone, Copy)]
pub struct SyntheticMiniZipEntry<'a> {
    /// The bytes as they stand in the archive.
    pub data: &'a [u8],
    /// Uncompressed size in bytes.
    pub uncompressed_size: u32,
    /// Compression method (`0`, `8`, `21`, `22`, etc.).
    pub method: u16,
}

/// Builds a structurally valid ForzaTech `.minizip` (`PGZP`) fixture (v100 or v101).
/// `folders` says how many entries each folder holds.
pub fn build_synthetic_minizip(
    version: u32,
    files_per_chunk: u32,
    folders: &[u32],
    entries: &[SyntheticMiniZipEntry<'_>],
) -> Vec<u8> {
    let per_block = files_per_chunk.max(1) as usize;
    let blocks = entries.len().div_ceil(per_block);
    let mut out = Vec::new();
    out.extend_from_slice(&MINIZIP_MAGIC);
    for word in [
        version,
        32,
        entries.len() as u32,
        folders.len() as u32,
        files_per_chunk,
        blocks as u32,
        0,
    ] {
        out.extend_from_slice(&word.to_le_bytes());
    }
    let mut before = 0u32;
    out.extend_from_slice(&before.to_le_bytes());
    let mut folder_of = Vec::new();
    for (folder, &count) in folders.iter().enumerate() {
        before += count;
        out.extend_from_slice(&before.to_le_bytes());
        folder_of.extend(std::iter::repeat_n(folder as u16, count as usize));
    }
    out.resize(out.len().next_multiple_of(8), 0);

    let mut data = Vec::new();
    let data_start = (out.len() + blocks * 8 + (entries.len() + 1) * 12).next_multiple_of(8);
    let mut base = 0usize;
    for (index, entry) in entries.iter().enumerate() {
        if index % per_block == 0 {
            base = data.len();
            out.extend_from_slice(&((data_start + base) as u64).to_le_bytes());
        }
        let padding = (entry.data.len().next_multiple_of(4) - entry.data.len()) as u16;
        let shift = if version >= 101 { 12 } else { 14 };
        out.extend_from_slice(&((data.len() - base) as u32).to_le_bytes());
        out.extend_from_slice(&entry.uncompressed_size.to_le_bytes());
        out.extend_from_slice(&(entry.method | padding << shift).to_le_bytes());
        let folder = folder_of.get(index).copied().unwrap_or(0);
        out.extend_from_slice(&folder.to_le_bytes());
        data.extend_from_slice(entry.data);
        data.resize(data.len() + usize::from(padding), 0);
    }
    out.extend_from_slice(&((data.len() - base) as u32).to_le_bytes());
    out.extend_from_slice(&[0; 8]);
    out.resize(data_start, 0);
    out.extend_from_slice(&data);
    out
}
