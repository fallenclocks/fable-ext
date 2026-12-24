//! Localization `.str` string table reader and writer (`FSTR` UTF-8/UTF-16LE and
//! ForzaTech `LSBL`/`LSB2` and the named table of Forza Horizon 6).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::FormatError;
use crate::reader::{checked_capacity, ByteReader, Endianness};

/// Canonical FableExt `.str` table magic (`b"FSTR"`).
pub const FSTR_MAGIC: [u8; 4] = *b"FSTR";

/// Supported canonical `FSTR` version (`1`).
pub const FSTR_VERSION: u16 = 1;

/// ForzaTech localization string table v1 magic (`b"LSBL"`).
pub const LSBL_MAGIC: [u8; 4] = *b"LSBL";

/// ForzaTech localization string table v2 magic (`b"LSB2"`).
pub const LSB2_MAGIC: [u8; 4] = *b"LSB2";

/// First two bytes of the string tables of Forza Horizon 6. The table's name follows, so
/// [`is_named_table`] looks at more than these.
pub const NAMED_TABLE_MARK: [u8; 2] = [0x00, 0x08];

/// Bytes for the name of a named table, filled up with zeros.
const NAMED_TABLE_NAME: usize = 128;

/// Maximum entries accepted in a `.str` string table (OOM guard).
pub const MAX_STR_ENTRIES: usize = 1_000_000;

/// Maximum section count accepted in a ForzaTech `LSBL`/`LSB2` file.
pub const MAX_LSB_SECTIONS: usize = 32;

const FSTR_FLAG_HAS_KEYS: u8 = 0x01;
const FSTR_FLAG_HAS_HASHES: u8 = 0x02;
const FSTR_KEY_ABSENT: u32 = u32::MAX;

/// Detected `.str` binary dialect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StrFormatKind {
    /// Canonical FableExt `FSTR` with UTF-8 string payloads.
    FstrUtf8,
    /// Canonical FableExt `FSTR` with UTF-16LE string payloads.
    FstrUtf16Le,
    /// ForzaTech `LSBL` v1 localization string table.
    ForzaLsbl,
    /// ForzaTech `LSB2` v2 localization string table.
    ForzaLsb2,
    /// String table of Forza Horizon 6: UTF-8 texts and keys, both under a 32-bit hash.
    ForzaNamed,
}

/// Text payload encoding for writing canonical `FSTR` tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StrEncoding {
    /// UTF-8 encoded values.
    Utf8,
    /// UTF-16LE encoded values.
    Utf16Le,
}

/// Single localization string entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StrEntry {
    /// Numeric key hash (`FNV-1a` 64-bit for `FSTR`, 16-bit for `LSBL`/`LSB2`,
    /// 32-bit for the named table).
    pub key_hash: u64,
    /// Optional human-readable string key when present in the table.
    pub key: Option<String>,
    /// Decoded localization text value.
    pub value: String,
}

/// Parsed localization `.str` string table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StrTable {
    /// Detected `.str` format dialect.
    pub dialect: StrFormatKind,
    /// Format version number.
    pub version: u16,
    /// Ordered localization entries.
    pub entries: Vec<StrEntry>,
}

/// Concise inspection summary for a `.str` string table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StrTableSummary {
    /// Detected `.str` format dialect.
    pub dialect: StrFormatKind,
    /// Format version number.
    pub version: u16,
    /// Total number of string entries.
    pub entry_count: usize,
    /// Total inspected input length in bytes.
    pub total_bytes: usize,
    /// Up to 8 sample keys (or hex hashes if keyless) for quick inspection.
    pub sample_keys: Vec<String>,
}

impl StrTable {
    /// Parses a `.str` buffer in `FSTR`, `LSBL`, `LSB2` or named-table format.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, FormatError> {
        if bytes.len() < 4 {
            return Err(FormatError::Truncated {
                context: "str_table.magic",
                offset: 0,
                needed: 4,
                available: bytes.len(),
            });
        }
        let magic = [bytes[0], bytes[1], bytes[2], bytes[3]];
        match magic {
            FSTR_MAGIC => parse_fstr(bytes),
            LSBL_MAGIC => parse_lsbl(bytes),
            LSB2_MAGIC => parse_lsb2(bytes),
            _ if is_named_table(bytes) => parse_named(bytes),
            _ => Err(FormatError::InvalidMagic {
                format: "str_table",
                expected: "b\"FSTR\", b\"LSBL\", b\"LSB2\", or a named table",
                found: magic.to_vec(),
            }),
        }
    }

    /// Serializes this string table deterministically in canonical `FSTR` v1 format.
    pub fn to_bytes(&self, encoding: StrEncoding) -> Result<Vec<u8>, FormatError> {
        let entry_count =
            u32::try_from(self.entries.len()).map_err(|_| FormatError::BoundsOverflow {
                context: "str_table.fstr.encode.entry_count",
                detail: "entry count exceeds u32::MAX".to_string(),
            })?;
        let has_keys = self.entries.iter().any(|e| e.key.is_some());
        let mut flags = FSTR_FLAG_HAS_HASHES;
        if has_keys {
            flags |= FSTR_FLAG_HAS_KEYS;
        }
        let enc_byte = match encoding {
            StrEncoding::Utf8 => 0u8,
            StrEncoding::Utf16Le => 1u8,
        };

        let mut out = Vec::with_capacity(16 + self.entries.len() * 32);
        out.extend_from_slice(&FSTR_MAGIC);
        out.extend_from_slice(&FSTR_VERSION.to_le_bytes());
        out.push(enc_byte);
        out.push(flags);
        out.extend_from_slice(&entry_count.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // reserved

        for entry in &self.entries {
            let (key_bytes, key_len) = match &entry.key {
                Some(k) => {
                    let kb = k.as_bytes();
                    let klen = u32::try_from(kb.len())
                        .ok()
                        .filter(|&n| n != FSTR_KEY_ABSENT)
                        .ok_or_else(|| FormatError::BoundsOverflow {
                            context: "str_table.fstr.encode.key_len",
                            detail: "key byte length exceeds FSTR maximum".to_string(),
                        })?;
                    (kb, klen)
                }
                None => (&[][..], if has_keys { FSTR_KEY_ABSENT } else { 0u32 }),
            };

            let val_bytes: Vec<u8> = match encoding {
                StrEncoding::Utf8 => entry.value.as_bytes().to_vec(),
                StrEncoding::Utf16Le => {
                    let mut buf = Vec::with_capacity(entry.value.len() * 2);
                    for unit in entry.value.encode_utf16() {
                        buf.extend_from_slice(&unit.to_le_bytes());
                    }
                    buf
                }
            };
            let val_len =
                u32::try_from(val_bytes.len()).map_err(|_| FormatError::BoundsOverflow {
                    context: "str_table.fstr.encode.val_len",
                    detail: "value byte length exceeds u32::MAX".to_string(),
                })?;

            out.extend_from_slice(&entry.key_hash.to_le_bytes());
            out.extend_from_slice(&key_len.to_le_bytes());
            out.extend_from_slice(&val_len.to_le_bytes());
            out.extend_from_slice(key_bytes);
            out.extend_from_slice(&val_bytes);
        }

        Ok(out)
    }

    /// Computes a concise serializable [`StrTableSummary`].
    pub fn summary(&self, total_bytes: usize) -> StrTableSummary {
        let sample_keys = self
            .entries
            .iter()
            .take(8)
            .map(|entry| match &entry.key {
                Some(k) => k.clone(),
                None => format!("0x{:016x}", entry.key_hash),
            })
            .collect();
        StrTableSummary {
            dialect: self.dialect,
            version: self.version,
            entry_count: self.entries.len(),
            total_bytes,
            sample_keys,
        }
    }
}

/// Parses a `.str` buffer directly into a [`StrTableSummary`].
pub fn parse_str_table_summary(bytes: &[u8]) -> Result<StrTableSummary, FormatError> {
    Ok(StrTable::from_bytes(bytes)?.summary(bytes.len()))
}

/// Whether `bytes` start like a string table of Forza Horizon 6: the mark, a name in plain
/// letters filled up with zeros, and a first section right behind the header.
#[must_use]
pub fn is_named_table(bytes: &[u8]) -> bool {
    let Some(name) = bytes.get(2..2 + NAMED_TABLE_NAME) else {
        return false;
    };
    let letters = name.iter().position(|b| *b == 0).unwrap_or(name.len());
    let mut reader = ByteReader::new(&bytes[2 + NAMED_TABLE_NAME..]);
    let (Ok(sections), Ok(first)) = (
        reader.read_u16_le("str_table.named.sections"),
        reader.read_u32_le("str_table.named.section_offset"),
    ) else {
        return false;
    };
    bytes.starts_with(&NAMED_TABLE_MARK)
        && letters > 0
        && name[..letters].iter().all(|b| matches!(b, b' '..=b'~'))
        && name[letters..].iter().all(|b| *b == 0)
        && first as usize == 4 + NAMED_TABLE_NAME + 4 * usize::from(sections)
}

/// Header: mark, name, 16-bit number of sections, 32-bit offset of each. The first section holds
/// the texts and the second their keys, under the same hashes in the same order.
fn parse_named(bytes: &[u8]) -> Result<StrTable, FormatError> {
    let mut reader = ByteReader::new(bytes);
    reader.skip(2 + NAMED_TABLE_NAME, "str_table.named.name")?;
    let count = usize::from(reader.read_u16_le("str_table.named.sections")?);
    let _ = checked_capacity(
        count,
        4,
        reader.remaining(),
        MAX_LSB_SECTIONS,
        "str_table.named.sections",
    )?;
    // Offsets may overlap in a forged file, so what they decode to is bounded.
    let mut budget = bytes.len().saturating_mul(8).max(64 * 1024);
    let mut sections = Vec::with_capacity(2);
    for _ in 0..count.min(2) {
        let offset = reader.read_u32_le("str_table.named.section_offset")? as usize;
        sections.push(read_named_section(bytes, offset, &mut budget)?);
    }
    let mut sections = sections.into_iter();
    let texts = sections.next().unwrap_or_default();
    let keys = sections.next();
    if let Some(keys) = &keys {
        let same = keys.len() == texts.len() && keys.iter().zip(&texts).all(|(k, t)| k.0 == t.0);
        if !same {
            return Err(FormatError::CorruptArchive {
                context: "str_table.named.keys",
                detail: "the keys do not have the hashes of the texts".to_owned(),
            });
        }
    }
    let mut keys = keys.into_iter().flatten();
    let entries = texts
        .into_iter()
        .map(|(hash, value)| StrEntry {
            key_hash: u64::from(hash),
            key: keys.next().map(|(_, key)| key),
            value,
        })
        .collect();
    Ok(StrTable {
        dialect: StrFormatKind::ForzaNamed,
        version: u16::from_le_bytes(NAMED_TABLE_MARK),
        entries,
    })
}

/// A section: its size, the size of its texts, the number of entries, a hash and an offset for
/// each, then the texts, each with a zero byte behind it.
fn read_named_section(
    bytes: &[u8],
    offset: usize,
    budget: &mut usize,
) -> Result<Vec<(u32, String)>, FormatError> {
    const CONTEXT: &str = "str_table.named.section";
    let corrupt = |detail: String| FormatError::CorruptArchive {
        context: CONTEXT,
        detail,
    };
    let mut reader = ByteReader::new(bytes);
    reader.set_position(offset, CONTEXT)?;
    let size = reader.read_u32_le(CONTEXT)? as usize;
    let text_bytes = reader.read_u32_le(CONTEXT)? as usize;
    let count = reader.read_u32_le(CONTEXT)? as usize;
    let capacity = checked_capacity(count, 8, reader.remaining(), MAX_STR_ENTRIES, CONTEXT)?;
    if count.checked_mul(8).and_then(|n| n.checked_add(text_bytes)) != Some(size) {
        return Err(corrupt(format!(
            "size {size} is not that of {count} entries and {text_bytes} bytes of text"
        )));
    }
    let mut places = Vec::with_capacity(capacity);
    for _ in 0..count {
        places.push((reader.read_u32_le(CONTEXT)?, reader.read_u32_le(CONTEXT)?));
    }
    let texts_at = reader.position();
    let texts = reader.read_bytes(text_bytes, CONTEXT)?;
    let mut out = Vec::with_capacity(capacity);
    for (hash, start) in places {
        let start = start as usize;
        let text = texts
            .get(start..)
            .and_then(|rest| rest.split_at_checked(rest.iter().position(|b| *b == 0)?))
            .map(|(text, _)| text)
            .ok_or_else(|| corrupt(format!("the text at {start} does not end in the section")))?;
        *budget =
            budget
                .checked_sub(text.len() + 1)
                .ok_or_else(|| FormatError::BoundsOverflow {
                    context: CONTEXT,
                    detail: "the entries decode to far more text than the file holds".to_owned(),
                })?;
        let text = std::str::from_utf8(text).map_err(|e| FormatError::InvalidUtf8 {
            context: CONTEXT,
            offset: texts_at + start,
            detail: e.to_string(),
        })?;
        out.push((hash, text.to_owned()));
    }
    Ok(out)
}

/// The name inside a named string table. The game gives it the name of the file.
#[must_use]
pub fn named_table_name(bytes: &[u8]) -> Option<&str> {
    let name = is_named_table(bytes).then(|| &bytes[2..2 + NAMED_TABLE_NAME])?;
    let end = name.iter().position(|b| *b == 0).unwrap_or(name.len());
    std::str::from_utf8(&name[..end]).ok()
}

/// Builds a named string table, laid out like those of Forza Horizon 6. Every entry needs its
/// key and the game's own 32-bit hash for it: how the game computes that hash is not known.
pub fn encode_named_table(name: &str, entries: &[StrEntry]) -> Result<Vec<u8>, FormatError> {
    let overflow = |detail: String| FormatError::BoundsOverflow {
        context: "str_table.named.encode",
        detail,
    };
    if name.is_empty() || name.len() > NAMED_TABLE_NAME {
        return Err(overflow(format!(
            "the name must have 1 to {NAMED_TABLE_NAME} bytes"
        )));
    }
    let word = |n: usize| {
        u32::try_from(n)
            .map(u32::to_le_bytes)
            .map_err(|_| overflow(format!("{n} does not fit in 32 bits")))
    };
    let section = |texts: &mut dyn Iterator<Item = (u64, &str)>| {
        let (mut index, mut block) = (Vec::new(), Vec::new());
        for (hash, text) in texts {
            if text.contains('\0') {
                return Err(overflow("a text contains a zero byte".to_owned()));
            }
            let hash = u32::try_from(hash)
                .map_err(|_| overflow(format!("{hash:#x} is not a 32-bit hash")))?;
            index.extend_from_slice(&hash.to_le_bytes());
            index.extend_from_slice(&word(block.len())?);
            block.extend_from_slice(text.as_bytes());
            block.push(0);
        }
        let mut out = Vec::with_capacity(12 + index.len() + block.len());
        for n in [index.len() + block.len(), block.len(), index.len() / 8] {
            out.extend_from_slice(&word(n)?);
        }
        out.append(&mut index);
        out.append(&mut block);
        Ok(out)
    };
    if entries.iter().any(|e| e.key.is_none()) {
        return Err(overflow("an entry has no key".to_owned()));
    }
    let texts = section(&mut entries.iter().map(|e| (e.key_hash, e.value.as_str())))?;
    let keys = section(
        &mut entries
            .iter()
            .map(|e| (e.key_hash, e.key.as_deref().unwrap_or_default())),
    )?;
    let mut out = NAMED_TABLE_MARK.to_vec();
    out.extend_from_slice(name.as_bytes());
    out.resize(2 + NAMED_TABLE_NAME, 0);
    out.extend_from_slice(&2u16.to_le_bytes());
    let first = out.len() + 8;
    out.extend_from_slice(&word(first)?);
    out.extend_from_slice(&word(first + texts.len())?);
    out.extend(texts);
    out.extend(keys);
    Ok(out)
}

fn parse_fstr(bytes: &[u8]) -> Result<StrTable, FormatError> {
    let mut reader = ByteReader::new(bytes);
    let _magic = reader.read_array::<4>("str_table.fstr.magic")?;
    let version = reader.read_u16_le("str_table.fstr.version")?;
    if version != FSTR_VERSION {
        return Err(FormatError::UnsupportedVersion {
            format: "fstr",
            version: version.to_string(),
        });
    }
    let encoding_raw = reader.read_u8("str_table.fstr.encoding")?;
    let (encoding, format) = match encoding_raw {
        0 => (StrEncoding::Utf8, StrFormatKind::FstrUtf8),
        1 => (StrEncoding::Utf16Le, StrFormatKind::FstrUtf16Le),
        other => {
            return Err(FormatError::InvalidValueTag {
                context: "str_table.fstr.encoding",
                tag: other,
                offset: 6,
            });
        }
    };
    let flags = reader.read_u8("str_table.fstr.flags")?;
    if (flags & !(FSTR_FLAG_HAS_KEYS | FSTR_FLAG_HAS_HASHES)) != 0 {
        return Err(FormatError::UnsupportedVersion {
            format: "fstr",
            version: format!("v{version} (unknown flags 0x{flags:02x})"),
        });
    }
    let entry_count = reader.read_u32_le("str_table.fstr.entry_count")? as usize;
    let _reserved = reader.read_u32_le("str_table.fstr.reserved")?;

    let cap = checked_capacity(
        entry_count,
        16,
        reader.remaining(),
        MAX_STR_ENTRIES,
        "str_table.fstr.entries",
    )?;
    let mut entries = Vec::with_capacity(cap);

    for _ in 0..entry_count {
        let key_hash = reader.read_u64_le("str_table.fstr.entry.key_hash")?;
        let key_len_raw = reader.read_u32_le("str_table.fstr.entry.key_len")?;
        let val_len = reader.read_u32_le("str_table.fstr.entry.val_len")? as usize;

        let has_keys_flag = (flags & FSTR_FLAG_HAS_KEYS) != 0;
        let key = if (has_keys_flag && key_len_raw == FSTR_KEY_ABSENT)
            || (!has_keys_flag && key_len_raw == 0)
        {
            None
        } else {
            let key_len = key_len_raw as usize;
            let key_start = reader.position();
            let key_raw = reader.read_bytes(key_len, "str_table.fstr.entry.key")?;
            let s = std::str::from_utf8(key_raw).map_err(|err| FormatError::InvalidUtf8 {
                context: "str_table.fstr.key",
                offset: key_start,
                detail: err.to_string(),
            })?;
            Some(s.to_owned())
        };

        let val_start = reader.position();
        let val_raw = reader.read_bytes(val_len, "str_table.fstr.entry.val")?;
        let value = match encoding {
            StrEncoding::Utf8 => std::str::from_utf8(val_raw)
                .map_err(|err| FormatError::InvalidUtf8 {
                    context: "str_table.fstr.value_utf8",
                    offset: val_start,
                    detail: err.to_string(),
                })?
                .to_owned(),
            StrEncoding::Utf16Le => decode_utf16_strict(
                val_raw,
                Endianness::Little,
                val_start,
                "str_table.fstr.value_utf16le",
            )?,
        };

        entries.push(StrEntry {
            key_hash,
            key,
            value,
        });
    }

    if reader.remaining() != 0 {
        return Err(FormatError::CorruptArchive {
            context: "str_table.fstr.trailing_bytes",
            detail: format!("found {} trailing bytes", reader.remaining()),
        });
    }

    Ok(StrTable {
        dialect: format,
        version,
        entries,
    })
}

fn parse_lsbl(bytes: &[u8]) -> Result<StrTable, FormatError> {
    let mut reader = ByteReader::new(bytes);
    let _magic = reader.read_array::<4>("str_table.lsbl.magic")?;
    let header_size = reader.read_u32_le("str_table.lsbl.header_size")? as usize;
    let section_count = reader.read_u32_le("str_table.lsbl.section_count")? as usize;
    if header_size > bytes.len() {
        return Err(FormatError::Truncated {
            context: "str_table.lsbl.header_size",
            offset: 0,
            needed: header_size,
            available: bytes.len(),
        });
    }
    parse_lsb_sections(
        bytes,
        &mut reader,
        section_count,
        Endianness::Little,
        StrFormatKind::ForzaLsbl,
        1,
    )
}

fn parse_lsb2(bytes: &[u8]) -> Result<StrTable, FormatError> {
    let mut reader = ByteReader::new(bytes);
    let _magic = reader.read_array::<4>("str_table.lsb2.magic")?;
    let flags_endian = reader.read_u32_le("str_table.lsb2.flags")?;
    let endian = if (flags_endian & 0x01) != 0 {
        Endianness::Big
    } else {
        Endianness::Little
    };
    let version = reader.read_u16(endian, "str_table.lsb2.version")?;
    let _reserved = reader.read_u16(endian, "str_table.lsb2.reserved")?;
    let header_size = reader.read_u32(endian, "str_table.lsb2.header_size")? as usize;
    let section_count = reader.read_u32(endian, "str_table.lsb2.section_count")? as usize;
    if header_size > bytes.len() {
        return Err(FormatError::Truncated {
            context: "str_table.lsb2.header_size",
            offset: 0,
            needed: header_size,
            available: bytes.len(),
        });
    }
    parse_lsb_sections(
        bytes,
        &mut reader,
        section_count,
        endian,
        StrFormatKind::ForzaLsb2,
        version,
    )
}

fn parse_lsb_sections(
    bytes: &[u8],
    reader: &mut ByteReader<'_>,
    section_count: usize,
    endian: Endianness,
    format: StrFormatKind,
    version: u16,
) -> Result<StrTable, FormatError> {
    if section_count == 0 {
        return Err(FormatError::CorruptArchive {
            context: "str_table.lsb.sections",
            detail: "section_count must be at least 1".to_string(),
        });
    }
    let cap = checked_capacity(
        section_count,
        4,
        reader.remaining(),
        MAX_LSB_SECTIONS,
        "str_table.lsb.section_offsets",
    )?;
    let mut section_offsets = Vec::with_capacity(cap);
    for _ in 0..section_count {
        section_offsets.push(reader.read_u32(endian, "str_table.lsb.section_offset")? as usize);
    }

    // Section 0: UTF-16 strings
    let sec0_slice =
        read_lsb_section_slice(bytes, section_offsets[0], endian, "str_table.lsb.sec0")?;
    let mut s0 = ByteReader::new(sec0_slice);
    let _sec0_size = s0.read_u32(endian, "str_table.lsb.sec0.size")?;
    let str_count = s0.read_u32(endian, "str_table.lsb.sec0.count")? as usize;
    let str_cap = checked_capacity(
        str_count,
        8,
        s0.remaining(),
        MAX_STR_ENTRIES,
        "str_table.lsb.sec0.entries",
    )?;
    let mut raw_strings: Vec<(u16, usize)> = Vec::with_capacity(str_cap);
    for _ in 0..str_count {
        let hash = s0.read_u16(endian, "str_table.lsb.sec0.hash")?;
        let _reserved = s0.read_u16(endian, "str_table.lsb.sec0.reserved")?;
        let wchar_offset = s0.read_u32(endian, "str_table.lsb.sec0.wchar_offset")? as usize;
        let byte_offset =
            wchar_offset
                .checked_mul(2)
                .ok_or_else(|| FormatError::BoundsOverflow {
                    context: "str_table.lsb.sec0.wchar_offset",
                    detail: format!("UTF-16 offset {wchar_offset} overflowed"),
                })?;
        raw_strings.push((hash, byte_offset));
    }
    let str_data_base = s0.position();
    let str_data = &sec0_slice[str_data_base..];

    let max_decoded_bytes = bytes
        .len()
        .saturating_mul(8)
        .clamp(64 * 1024, 64 * 1024 * 1024);
    let mut decoded_bytes = 0usize;

    // Optional Section 1: UTF-8 ID keys joined by 16-bit hash
    let mut key_by_hash: BTreeMap<u16, String> = BTreeMap::new();
    if section_offsets.len() >= 2 {
        let sec1_slice =
            read_lsb_section_slice(bytes, section_offsets[1], endian, "str_table.lsb.sec1")?;
        let mut s1 = ByteReader::new(sec1_slice);
        let _sec1_size = s1.read_u32(endian, "str_table.lsb.sec1.size")?;
        let key_count = s1.read_u32(endian, "str_table.lsb.sec1.count")? as usize;
        let key_cap = checked_capacity(
            key_count,
            8,
            s1.remaining(),
            MAX_STR_ENTRIES,
            "str_table.lsb.sec1.entries",
        )?;
        let mut key_records = Vec::with_capacity(key_cap);
        for _ in 0..key_count {
            let hash = s1.read_u16(endian, "str_table.lsb.sec1.hash")?;
            let _line = s1.read_u16(endian, "str_table.lsb.sec1.line")?;
            let byte_offset = s1.read_u32(endian, "str_table.lsb.sec1.byte_offset")? as usize;
            key_records.push((hash, byte_offset));
        }
        let key_data_base = s1.position();
        let key_data = &sec1_slice[key_data_base..];
        for (hash, offset) in key_records {
            let diag_offset = section_offsets[1]
                .saturating_add(key_data_base)
                .saturating_add(offset);
            if offset >= key_data.len() {
                return Err(FormatError::Truncated {
                    context: "str_table.lsb.sec1.key_string",
                    offset: diag_offset,
                    needed: 1,
                    available: 0,
                });
            }
            let tail = &key_data[offset..];
            let nul_pos =
                tail.iter()
                    .position(|&b| b == 0)
                    .ok_or_else(|| FormatError::CorruptArchive {
                        context: "str_table.lsb.sec1.key_nul",
                        detail: "unterminated UTF-8 key string in LSB section 1".to_string(),
                    })?;
            charge_decoded_bytes(
                &mut decoded_bytes,
                nul_pos,
                max_decoded_bytes,
                "str_table.lsb.sec1.budget",
            )?;
            let key_str =
                std::str::from_utf8(&tail[..nul_pos]).map_err(|err| FormatError::InvalidUtf8 {
                    context: "str_table.lsb.sec1.key_utf8",
                    offset: diag_offset,
                    detail: err.to_string(),
                })?;
            key_by_hash.insert(hash, key_str.to_owned());
        }
    }

    let mut entries = Vec::with_capacity(raw_strings.len());
    let mut units: Vec<u16> = Vec::new();
    for (hash, offset) in raw_strings {
        let diag_offset = section_offsets[0]
            .saturating_add(str_data_base)
            .saturating_add(offset);
        if offset >= str_data.len() {
            return Err(FormatError::Truncated {
                context: "str_table.lsb.sec0.string",
                offset: diag_offset,
                needed: 2,
                available: 0,
            });
        }
        let tail = &str_data[offset..];
        units.clear();
        let mut idx = 0usize;
        let mut found_nul = false;
        while idx + 1 < tail.len() {
            let unit = match endian {
                Endianness::Little => u16::from_le_bytes([tail[idx], tail[idx + 1]]),
                Endianness::Big => u16::from_be_bytes([tail[idx], tail[idx + 1]]),
            };
            if unit == 0 {
                found_nul = true;
                break;
            }
            units.push(unit);
            idx += 2;
        }
        if !found_nul {
            return Err(FormatError::CorruptArchive {
                context: "str_table.lsb.sec0.string_nul",
                detail: "unterminated UTF-16 string in LSB section 0".to_string(),
            });
        }
        // Every valid UTF-16 code unit produces at least 1 UTF-8 byte; reject before allocating `String`.
        if !decoded_bytes
            .checked_add(units.len())
            .is_some_and(|n| n <= max_decoded_bytes)
        {
            return Err(FormatError::BoundsOverflow {
                context: "str_table.lsb.sec0.budget",
                detail: format!(
                    "cumulative decoded string table bytes would exceed safety budget {max_decoded_bytes}"
                ),
            });
        }
        let value = decode_utf16_units(&units, diag_offset, "str_table.lsb.sec0.utf16")?;
        charge_decoded_bytes(
            &mut decoded_bytes,
            value.len(),
            max_decoded_bytes,
            "str_table.lsb.sec0.budget",
        )?;
        let key = match key_by_hash.get(&hash) {
            Some(k) => {
                charge_decoded_bytes(
                    &mut decoded_bytes,
                    k.len(),
                    max_decoded_bytes,
                    "str_table.lsb.sec0.key_budget",
                )?;
                Some(k.clone())
            }
            None => None,
        };
        entries.push(StrEntry {
            key_hash: u64::from(hash),
            key,
            value,
        });
    }

    Ok(StrTable {
        dialect: format,
        version,
        entries,
    })
}

fn charge_decoded_bytes(
    decoded_bytes: &mut usize,
    added: usize,
    max_decoded_bytes: usize,
    context: &'static str,
) -> Result<(), FormatError> {
    let next = decoded_bytes
        .checked_add(added)
        .ok_or_else(|| FormatError::BoundsOverflow {
            context,
            detail: "cumulative decoded string table bytes overflowed usize".to_string(),
        })?;
    if next > max_decoded_bytes {
        return Err(FormatError::BoundsOverflow {
            context,
            detail: format!(
                "cumulative decoded string table bytes {next} exceeds safety budget {max_decoded_bytes}"
            ),
        });
    }
    *decoded_bytes = next;
    Ok(())
}

fn read_lsb_section_slice<'a>(
    bytes: &'a [u8],
    section_offset: usize,
    endian: Endianness,
    context: &'static str,
) -> Result<&'a [u8], FormatError> {
    let reader = ByteReader::new(bytes);
    let size_bytes = reader.slice_at(section_offset, 4, context)?;
    let section_size = match endian {
        Endianness::Little => {
            u32::from_le_bytes([size_bytes[0], size_bytes[1], size_bytes[2], size_bytes[3]])
        }
        Endianness::Big => {
            u32::from_be_bytes([size_bytes[0], size_bytes[1], size_bytes[2], size_bytes[3]])
        }
    } as usize;
    if section_size < 8 {
        return Err(FormatError::CorruptArchive {
            context,
            detail: format!("LSB section size {section_size} is smaller than 8-byte header"),
        });
    }
    reader.slice_at(section_offset, section_size, context)
}

fn decode_utf16_strict(
    raw: &[u8],
    endian: Endianness,
    offset: usize,
    context: &'static str,
) -> Result<String, FormatError> {
    if !raw.len().is_multiple_of(2) {
        return Err(FormatError::InvalidUtf8 {
            context,
            offset,
            detail: format!("UTF-16 payload has odd byte length {}", raw.len()),
        });
    }
    let (chunks, _) = raw.as_chunks::<2>();
    let mut units = Vec::with_capacity(chunks.len());
    for &chunk in chunks {
        let unit = match endian {
            Endianness::Little => u16::from_le_bytes(chunk),
            Endianness::Big => u16::from_be_bytes(chunk),
        };
        units.push(unit);
    }
    decode_utf16_units(&units, offset, context)
}

fn decode_utf16_units(
    units: &[u16],
    offset: usize,
    context: &'static str,
) -> Result<String, FormatError> {
    let mut out = String::with_capacity(units.len());
    for ch in std::char::decode_utf16(units.iter().copied()) {
        match ch {
            Ok(c) => out.push(c),
            Err(err) => {
                return Err(FormatError::InvalidUtf8 {
                    context,
                    offset,
                    detail: format!("invalid UTF-16 surrogate: {err}"),
                });
            }
        }
    }
    Ok(out)
}

/// Builds a valid ForzaTech `LSB2` (v2) localization fixture with UTF-16 strings and UTF-8 ID keys.
pub fn encode_lsb2_fixture(
    endian: Endianness,
    entries: &[(u16, &str, &str)],
) -> Result<Vec<u8>, FormatError> {
    // Build Section 0 (UTF-16 strings)
    let mut sec0_records = Vec::new();
    let mut sec0_strings = Vec::new();
    let mut wchar_cursor = 0u32;
    for &(hash, _key, value) in entries {
        write_u16(&mut sec0_records, hash, endian);
        write_u16(&mut sec0_records, 0, endian);
        write_u32(&mut sec0_records, wchar_cursor, endian);
        let units: Vec<u16> = value.encode_utf16().collect();
        for u in &units {
            write_u16(&mut sec0_strings, *u, endian);
        }
        write_u16(&mut sec0_strings, 0, endian); // NUL terminator
        wchar_cursor = wchar_cursor
            .checked_add((units.len() + 1) as u32)
            .ok_or_else(|| FormatError::BoundsOverflow {
                context: "str_table.lsb2.encode.sec0",
                detail: "UTF-16 cursor overflow".to_string(),
            })?;
    }
    let sec0_size = (8 + sec0_records.len() + sec0_strings.len()) as u32;
    let mut sec0 = Vec::with_capacity(sec0_size as usize);
    write_u32(&mut sec0, sec0_size, endian);
    write_u32(&mut sec0, entries.len() as u32, endian);
    sec0.extend_from_slice(&sec0_records);
    sec0.extend_from_slice(&sec0_strings);

    // Build Section 1 (UTF-8 ID keys)
    let mut sec1_records = Vec::new();
    let mut sec1_keys = Vec::new();
    let mut key_cursor = 0u32;
    for (idx, &(hash, key, _value)) in entries.iter().enumerate() {
        write_u16(&mut sec1_records, hash, endian);
        write_u16(&mut sec1_records, idx as u16, endian);
        write_u32(&mut sec1_records, key_cursor, endian);
        sec1_keys.extend_from_slice(key.as_bytes());
        sec1_keys.push(0);
        key_cursor = key_cursor
            .checked_add((key.len() + 1) as u32)
            .ok_or_else(|| FormatError::BoundsOverflow {
                context: "str_table.lsb2.encode.sec1",
                detail: "key cursor overflow".to_string(),
            })?;
    }
    let sec1_size = (8 + sec1_records.len() + sec1_keys.len()) as u32;
    let mut sec1 = Vec::with_capacity(sec1_size as usize);
    write_u32(&mut sec1, sec1_size, endian);
    write_u32(&mut sec1, entries.len() as u32, endian);
    sec1.extend_from_slice(&sec1_records);
    sec1.extend_from_slice(&sec1_keys);

    let header_size = 28u32; // 4 magic + 4 flags + 2 ver + 2 res + 4 hdr_size + 4 sec_cnt + 2*4 offsets
    let sec0_offset = header_size;
    let sec1_offset = header_size + sec0_size;

    let mut out = Vec::with_capacity(header_size as usize + sec0.len() + sec1.len());
    out.extend_from_slice(&LSB2_MAGIC);
    let flags_endian = match endian {
        Endianness::Little => 0u32,
        Endianness::Big => 1u32,
    };
    out.extend_from_slice(&flags_endian.to_le_bytes());
    write_u16(&mut out, 2, endian);
    write_u16(&mut out, 0, endian);
    write_u32(&mut out, header_size, endian);
    write_u32(&mut out, 2, endian);
    write_u32(&mut out, sec0_offset, endian);
    write_u32(&mut out, sec1_offset, endian);
    out.extend_from_slice(&sec0);
    out.extend_from_slice(&sec1);
    Ok(out)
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
